using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using Microsoft.Win32;
using LiveleekHardware;

namespace LiveleekSetup {
    /// One thing the installer can fetch for Liveleek. Every download is checked before it is
    /// used: NVIDIA's DLLs by the Git blob hash and size of the pinned DLSS SDK tag (the same
    /// files the SDK's repository holds), SDL3's ZIP by the SHA-256 GitHub publishes for the
    /// release asset, Microsoft's installers by a valid Authenticode signature from Microsoft
    /// Corporation (their links always serve the current build, so no hash can be pinned).
    internal sealed class Component {
        public string Id, Title, Detail, Source, Url, BlobSha1, Sha256, Destination, ZipEntry, Arguments;
        public long Size;
        public bool Default, Microsoft;
        /// Liveleek does not run without it: always installed when missing (no switch), and the
        /// player accepts its maker's license `Terms` before Setup installs anything.
        public bool Required;
        public string Terms;
        /// Shown instead of the switch when nothing needs doing ("Installed", "Included").
        public string Present;
        public bool Selected;
    }

    internal sealed class Payload {
        public string Folder, Version;
        public bool HasSdl;
        /// The package carries the VC++ runtime DLLs larp.exe links against (1.2.x did; 1.3.12 does not).
        public bool HasVcRuntime;
    }

    internal sealed class InstallPlan {
        public string Game, Target;
        public bool Desktop, StartMenu;
        public bool ApplyWizardSettings;
        public HardwareSnapshot Hardware;
        public WizardSelection Wizard;
        public List<Component> Downloads = new List<Component>();
    }

    internal static class Engine {
        internal const string GameName = "game_scarlett_master.exe";
        /// Folders the package owns: files an older version left in them and the new one lacks are
        /// moved to the backup (as the launcher's update helper does).
        internal static readonly string[] PackageFolders = { "source/", "licenses/", "bin/shader-replace/", "bin/D3D12/", "assets/" };

        /// The player's own files and folders. A package that carries one (older FULL zips had a
        /// liveleek.json and temp folders) only fills it in when the install has none: it never
        /// replaces the player's settings, controls, caches or DLLs. temp/ is never copied.
        internal static readonly string[] PlayerFiles = { "liveleek.json", "controls.ini", "game-dir.txt" };
        internal static readonly string[] PlayerFolders = { "cache/", "data/", "logs/", "bin/dlss/", "bin/streamline/", "bin/fsr/" };
        internal static bool IsPlayerFile(string rel) {
            rel = rel.Replace('\\', '/');
            return PlayerFiles.Any(f => string.Equals(rel, f, StringComparison.OrdinalIgnoreCase)) ||
                   PlayerFolders.Any(f => rel.StartsWith(f, StringComparison.OrdinalIgnoreCase));
        }
        internal static bool IsScratch(string rel) { return rel.Replace('\\', '/').StartsWith("temp/", StringComparison.OrdinalIgnoreCase); }
        const string DlssTag = "v310.9.16";
        const string DlssRaw = "https://raw.githubusercontent.com/NVIDIA/DLSS/" + DlssTag + "/";
        const string RegistryKey = @"Software\Liveleek";

        static readonly HttpClient Http = MakeClient();
        static HttpClient MakeClient() {
            ServicePointManager.SecurityProtocol |= SecurityProtocolType.Tls12;
            var client = new HttpClient { Timeout = TimeSpan.FromMinutes(20) };
            // A generic client name only: nothing about the player or the PC.
            client.DefaultRequestHeaders.UserAgent.ParseAdd("Liveleek-Setup");
            return client;
        }

        // ---------------------------------------------------------------- the package

        /// The Liveleek folder this installer ships next to (the FULL ZIP's layout:
        /// "Install Liveleek.exe" beside "Liveleek\"), or null when it was started from inside a
        /// ZIP without extracting it.
        internal static Payload FindPayload(string setupFolder) {
            string folder = Path.Combine(setupFolder, "Liveleek");
            if (!File.Exists(Path.Combine(folder, "Liveleek.exe")) || !File.Exists(Path.Combine(folder, "bin", "larp.exe"))) return null;
            return new Payload {
                Folder = folder, Version = VersionOf(folder), HasSdl = File.Exists(Path.Combine(folder, "bin", "SDL3.dll")),
                HasVcRuntime = CarriesVcRuntime(folder)
            };
        }

        internal static bool CarriesVcRuntime(string folder) {
            return new[] { "vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll" }.All(d => File.Exists(Path.Combine(folder ?? "", "bin", d)));
        }

        /// The version an install or package names in BUILD.txt ("Liveleek 1.3.14.kangaroo").
        internal static string VersionOf(string folder) {
            try {
                string first = File.ReadLines(Path.Combine(folder, "BUILD.txt")).FirstOrDefault() ?? "";
                return first.StartsWith("Liveleek ", StringComparison.OrdinalIgnoreCase) ? first.Substring(9).Trim() : first.Trim();
            } catch (IOException) { return ""; } catch (UnauthorizedAccessException) { return ""; }
        }

        internal static bool IsInstall(string folder) {
            return !string.IsNullOrWhiteSpace(folder) && File.Exists(Path.Combine(folder, "Liveleek.exe"));
        }

        internal static bool IsGame(string folder) {
            return !string.IsNullOrWhiteSpace(folder) && File.Exists(Path.Combine(folder, GameName));
        }

        /// Where a second run looks first: the install this installer made last time.
        internal static string RememberedInstall() {
            using (var key = Registry.CurrentUser.OpenSubKey(RegistryKey)) {
                string dir = key?.GetValue("InstallDir") as string;
                return IsInstall(dir) ? dir : null;
            }
        }
        internal static string RememberedGame() {
            using (var key = Registry.CurrentUser.OpenSubKey(RegistryKey)) {
                string dir = key?.GetValue("GameDir") as string;
                return IsGame(dir) ? dir : null;
            }
        }

        /// The game folder an existing install points at: its saved settings, else its game-dir.txt.
        internal static string GameOfInstall(string install) {
            try {
                string json = Path.Combine(install, "liveleek.json");
                if (File.Exists(json)) {
                    string game = JsonString(File.ReadAllText(json), "Game");
                    if (!string.IsNullOrWhiteSpace(game)) {
                        string full = Path.GetFullPath(Path.IsPathRooted(game) ? game : Path.Combine(install, game));
                        if (full.EndsWith(GameName, StringComparison.OrdinalIgnoreCase)) full = Path.GetDirectoryName(full);
                        if (IsGame(full)) return full;
                    }
                }
                string hint = Path.Combine(install, "game-dir.txt");
                if (File.Exists(hint)) { string dir = File.ReadAllText(hint).Trim(); if (IsGame(dir)) return dir; }
            } catch (Exception e) when (e is IOException || e is UnauthorizedAccessException || e is ArgumentException || e is NotSupportedException) { }
            return null;
        }

        /// A top-level string value of the launcher's settings JSON (no parser in .NET Framework's
        /// box; the launcher writes plain System.Text.Json output).
        internal static string JsonString(string json, string name) {
            var m = Regex.Match(json, "\"" + Regex.Escape(name) + "\"\\s*:\\s*\"((?:[^\"\\\\]|\\\\.)*)\"", RegexOptions.IgnoreCase);
            if (!m.Success) return null;
            return Regex.Replace(m.Groups[1].Value, @"\\(u[0-9a-fA-F]{4}|.)", x => {
                string v = x.Groups[1].Value;
                if (v[0] == 'u') return ((char)Convert.ToInt32(v.Substring(1), 16)).ToString();
                switch (v[0]) { case 'n': return "\n"; case 't': return "\t"; case 'r': return "\r"; default: return v; }
            });
        }

        /// Where the DLSS DLLs go: the install's saved DLSS folder, else bin\dlss.
        internal static string DlssFolder(string install) {
            try {
                string json = Path.Combine(install, "liveleek.json");
                if (File.Exists(json)) {
                    string dlss = JsonString(File.ReadAllText(json), "Dlss");
                    if (!string.IsNullOrWhiteSpace(dlss)) return Path.GetFullPath(Path.IsPathRooted(dlss) ? dlss : Path.Combine(install, dlss));
                }
            } catch (Exception e) when (e is IOException || e is UnauthorizedAccessException || e is ArgumentException || e is NotSupportedException) { }
            return Path.Combine(install, "bin", "dlss");
        }

        /// The default install folder: a Liveleek folder in the game's own folder.
        internal static string DefaultTarget(string game) {
            return string.IsNullOrWhiteSpace(game) ? "" : Path.Combine(game, "Liveleek");
        }

        /// Why `target` cannot hold Liveleek, or null.
        internal static string CheckTarget(string target, string game, Payload payload) {
            if (string.IsNullOrWhiteSpace(target)) return "Choose where to install Liveleek.";
            string full;
            try { full = Path.GetFullPath(target.Trim()); } catch (Exception) { return "That install folder is not a valid path."; }
            if (!Path.IsPathRooted(full) || full.Length <= 3) return "Choose a folder, not the root of a drive.";
            if (Same(full, game)) return "Install Liveleek in its own folder, not straight into the game's files.";
            if (IsGame(full)) return "That folder holds the game. Choose a folder of its own for Liveleek.";
            if (payload != null && (Inside(full, payload.Folder) || Inside(payload.Folder, full)))
                return "Choose a folder outside the extracted ZIP.";
            foreach (var special in new[] { Environment.SpecialFolder.Windows, Environment.SpecialFolder.System })
                if (Inside(full, Environment.GetFolderPath(special))) return "Windows' own folders cannot hold Liveleek.";
            if (full.IndexOf(@"\WindowsApps", StringComparison.OrdinalIgnoreCase) >= 0) return "Store app folders cannot hold Liveleek.";
            return null;
        }

        internal static bool Same(string a, string b) {
            if (string.IsNullOrWhiteSpace(a) || string.IsNullOrWhiteSpace(b)) return false;
            return string.Equals(Path.GetFullPath(a).TrimEnd('\\'), Path.GetFullPath(b).TrimEnd('\\'), StringComparison.OrdinalIgnoreCase);
        }
        internal static bool Inside(string path, string folder) {
            if (string.IsNullOrWhiteSpace(path) || string.IsNullOrWhiteSpace(folder)) return false;
            string p = Path.GetFullPath(path).TrimEnd('\\') + "\\", f = Path.GetFullPath(folder).TrimEnd('\\') + "\\";
            return p.StartsWith(f, StringComparison.OrdinalIgnoreCase);
        }

        // ---------------------------------------------------------------- components

        internal static List<Component> Catalog(Payload payload, string target, WizardSelection wizard = null) {
            var gpus = Gpus();
            bool rtx = gpus.Any(g => g.IndexOf("NVIDIA", StringComparison.OrdinalIgnoreCase) >= 0 && g.IndexOf("RTX", StringComparison.OrdinalIgnoreCase) >= 0);
            bool rtx4050 = gpus.Any(g => Regex.IsMatch(g, @"RTX\s*(PRO\s*)?[45]0\d\d", RegexOptions.IgnoreCase));
            bool wantDlss = wizard?.Preset != null ? string.Equals(wizard.Preset.Upscaler, "dlss", StringComparison.OrdinalIgnoreCase) : rtx;
            bool wantDlssG = wizard?.FrameGen != null ? wizard.FrameGen.NeedsDlssG : rtx4050;
            bool wantDlssD = wizard != null && wizard.EnableRayReconstruction && (wizard.Preset?.RayTracing ?? false);
            string dlss = IsInstall(target) ? DlssFolder(target) : Path.Combine(target ?? "", "bin", "dlss");
            var list = new List<Component> {
                new Component {
                    Id = "webview2", Title = "Microsoft Edge WebView2 Runtime",
                    Detail = "Required · draws the Liveleek launcher window. Windows 11 usually has it already.",
                    Source = "Microsoft", Size = 2 << 20, Microsoft = true, Required = true, Terms = WebView2Terms,
                    Url = "https://go.microsoft.com/fwlink/p/?LinkId=2124703", Arguments = "/silent /install",
                    Present = WebView2Version() is string v ? "Installed · " + v : null, Default = true,
                },
                new Component {
                    Id = "dlss", Title = "NVIDIA DLSS Super Resolution",
                    Detail = "nvngx_dlss.dll 310.9.16 · AI upscaling on GeForce RTX cards.",
                    Source = "NVIDIA DLSS SDK (GitHub)", Size = 58956912, Default = wantDlss,
                    Url = DlssRaw + "lib/Windows_x86_64/rel/nvngx_dlss.dll", BlobSha1 = "23c4672e4a31ef303e8f98ff4f0d146bd1718ccf",
                    Destination = Path.Combine(dlss, "nvngx_dlss.dll"),
                },
                new Component {
                    Id = "dlssg", Title = "NVIDIA DLSS Frame Generation",
                    Detail = "nvngx_dlssg.dll 310.9.16 · generated frames on RTX 40 and 50 series.",
                    Source = "NVIDIA DLSS SDK (GitHub)", Size = 7506544, Default = wantDlssG,
                    Url = DlssRaw + "lib/Windows_x86_64/rel/nvngx_dlssg.dll", BlobSha1 = "71b8070cdced79e8df3414060337c84d91e38422",
                    Destination = Path.Combine(dlss, "nvngx_dlssg.dll"),
                },
                new Component {
                    Id = "dlssd", Title = "NVIDIA DLSS Ray Reconstruction",
                    Detail = "nvngx_dlssd.dll 310.9.16 · experimental; needs ray tracing and DLSS on.",
                    Source = "NVIDIA DLSS SDK (GitHub)", Size = 48343664, Default = wantDlssD,
                    Url = DlssRaw + "lib/Windows_x86_64/rel/nvngx_dlssd.dll", BlobSha1 = "36efb7890a7f5754935647c6b3510e21a096512f",
                    Destination = Path.Combine(dlss, "nvngx_dlssd.dll"),
                },
                new Component {
                    Id = "sdl3", Title = "SDL3 controller support",
                    Detail = "SDL3.dll 3.4.22 · Switch Pro, 8BitDo and other pads. Xbox controllers work without it.",
                    Source = "libsdl.org (GitHub release)", Size = 1168379, Default = false,
                    Url = "https://github.com/libsdl-org/SDL/releases/download/release-3.4.22/SDL3-3.4.22-win32-x64.zip",
                    Sha256 = "274a51d063f1e66dc4a529af80e52e5f9de382be3f045b84f0560d76b277f417", ZipEntry = "SDL3.dll",
                    Destination = Path.Combine(target ?? "", "bin", "SDL3.dll"),
                    Present = payload != null && payload.HasSdl ? "Included" : null,
                },
                new Component {
                    Id = "vcredist", Title = "Microsoft Visual C++ runtime (x64)",
                    Detail = "Required · larp.exe runs on it (VCRUNTIME140.dll, MSVCP140.dll).",
                    Source = "Microsoft", Size = 25 << 20, Microsoft = true, Default = true, Required = true, Terms = VcRuntimeTerms,
                    Url = "https://aka.ms/vs/17/release/vc_redist.x64.exe", Arguments = "/install /passive /norestart",
                    Present = VcRuntimeInstalled() ? "Installed" : null,
                },
            };
            foreach (var c in list) {
                if (c.Present == null && c.BlobSha1 != null && File.Exists(c.Destination))
                    c.Present = GitBlobSha1(c.Destination) == c.BlobSha1 ? "Installed" : "Your copy is kept";
                if (c.Present == null && c.Id == "sdl3" && File.Exists(c.Destination)) c.Present = "Installed";
                c.Selected = c.Present == null && (c.Default || c.Required);
            }
            // The required runtimes last, together, just above their license terms.
            return list.OrderBy(c => c.Required).ToList();
        }

        /// Microsoft's license terms for the two required runtimes, shown before Setup installs them.
        internal const string WebView2Terms = "https://developer.microsoft.com/microsoft-edge/api/eula/webview2";
        internal const string VcRuntimeTerms = "https://visualstudio.microsoft.com/license-terms/vs2022-cruntime/";

        /// The required components this plan installs (whose terms the player must accept).
        internal static List<Component> RequiredToInstall(IEnumerable<Component> catalog) {
            return catalog.Where(c => c.Required && c.Present == null).ToList();
        }

        internal static string WebView2Version() {
            const string client = @"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
            foreach (var key in new[] { @"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\" + client, @"HKEY_LOCAL_MACHINE\SOFTWARE\" + client, @"HKEY_CURRENT_USER\Software\" + client }) {
                try {
                    string pv = Registry.GetValue(key, "pv", null) as string;
                    if (!string.IsNullOrWhiteSpace(pv) && pv.Trim() != "0.0.0.0") return pv.Trim();
                } catch (System.Security.SecurityException) { } catch (IOException) { }
            }
            return null;
        }

        static bool VcRuntimeInstalled() {
            foreach (var key in new[] { @"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64", @"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Microsoft\VisualStudio\14.0\VC\Runtimes\x64" }) {
                try { if (Registry.GetValue(key, "Installed", null) is int i && i == 1) return true; }
                catch (System.Security.SecurityException) { } catch (IOException) { }
            }
            return false;
        }

        /// Display adapter names, from the registry's display class (no WMI service needed).
        internal static List<string> Gpus() {
            var names = new List<string>();
            try {
                using (var cls = Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}")) {
                    if (cls != null)
                        foreach (string sub in cls.GetSubKeyNames()) {
                            try { using (var k = cls.OpenSubKey(sub)) if (k?.GetValue("DriverDesc") is string d) names.Add(d); }
                            catch (System.Security.SecurityException) { }
                        }
                }
            } catch (System.Security.SecurityException) { }
            return names;
        }

        // ---------------------------------------------------------------- hashes

        internal static string Sha256(string path) {
            using (var sha = SHA256.Create()) using (var input = File.OpenRead(path)) return Hex(sha.ComputeHash(input));
        }

        /// Git's object name of a file: SHA-1 over "blob <size>\0" and its bytes. NVIDIA's DLSS
        /// repository names each DLL so at the pinned tag.
        internal static string GitBlobSha1(string path) {
            using (var sha = SHA1.Create()) using (var input = File.OpenRead(path)) {
                byte[] header = Encoding.ASCII.GetBytes("blob " + input.Length + "\0");
                sha.TransformBlock(header, 0, header.Length, null, 0);
                var buffer = new byte[1 << 16]; int n;
                while ((n = input.Read(buffer, 0, buffer.Length)) > 0) sha.TransformBlock(buffer, 0, n, null, 0);
                sha.TransformFinalBlock(buffer, 0, 0);
                return Hex(sha.Hash);
            }
        }

        static string Hex(byte[] bytes) {
            var s = new StringBuilder(bytes.Length * 2);
            foreach (byte b in bytes) s.Append(b.ToString("x2"));
            return s.ToString();
        }

        // ---------------------------------------------------------------- installing

        internal sealed class Report {
            public readonly List<string> Warnings = new List<string>();
            /// Required components that did not install: Liveleek will not run until they do.
            public readonly List<string> RequiredFailed = new List<string>();
            public string BackupFolder;
            public bool Updated;
            public string Previous;
            public int Copied, Kept, Moved, PlayerKept;
        }

        /// Runs the plan: the package first (an existing install is updated in place), then the
        /// downloads, then shortcuts. `progress` gets a fraction 0..1 and a line to show.
        internal static Report Install(InstallPlan plan, Payload payload, Action<double, string> progress, CancellationToken cancel) {
            var report = new Report();
            string target = Path.GetFullPath(plan.Target);
            CloseCheck(target);
            report.Updated = IsInstall(target);
            report.Previous = report.Updated ? VersionOf(target) : null;
            Directory.CreateDirectory(target);

            long downloadBytes = plan.Downloads.Sum(d => Math.Max(1, d.Size));
            long packageBytes = Directory.EnumerateFiles(payload.Folder, "*", SearchOption.AllDirectories).Sum(f => new FileInfo(f).Length);
            double packageShare = downloadBytes == 0 ? 0.95 : 0.6;
            CopyPackage(payload.Folder, target, report, (f, line) => progress(f * packageShare, line), cancel);

            // The launcher reads game-dir.txt for a fresh profile (Install.Read); saved settings keep their own.
            string gameHint = Path.Combine(target, "game-dir.txt");
            if (!string.IsNullOrWhiteSpace(plan.Game) && !File.Exists(gameHint))
                File.WriteAllText(gameHint, Path.GetFullPath(plan.Game), new UTF8Encoding(false));

            double at = packageShare, per = plan.Downloads.Count == 0 ? 0 : (0.97 - packageShare) / downloadBytes;
            string temp = Path.Combine(Path.GetTempPath(), "Liveleek-Setup-" + Guid.NewGuid().ToString("N"));
            try {
                foreach (var c in plan.Downloads) {
                    cancel.ThrowIfCancellationRequested();
                    double start = at, span = Math.Max(1, c.Size) * per;
                    try {
                        Fetch(c, temp, target, (f, line) => progress(start + span * f, line), cancel);
                    } catch (OperationCanceledException) { throw; }
                    catch (Exception e) { (c.Required ? report.RequiredFailed : report.Warnings).Add(c.Title + ": " + e.GetBaseException().Message); }
                    at = start + span;
                }
            } finally { try { if (Directory.Exists(temp)) Directory.Delete(temp, true); } catch (Exception) { } }

            if (plan.ApplyWizardSettings && plan.Wizard?.Preset != null && plan.Hardware != null) {
                progress(0.975, "Saving hardware-optimized profile…");
                WriteWizardProfile(target, plan.Game, plan.Wizard, plan.Hardware);
            }

            progress(0.98, "Adding shortcuts…");
            string exe = Path.Combine(target, "Liveleek.exe");
            try {
                if (plan.Desktop) Native.Shortcut(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory), "Liveleek.lnk"), exe, target, "Liveleek launcher");
                if (plan.StartMenu) Native.Shortcut(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Programs), "Liveleek.lnk"), exe, target, "Liveleek launcher");
            } catch (Exception e) { report.Warnings.Add("Shortcuts: " + e.GetBaseException().Message); }
            try {
                using (var key = Registry.CurrentUser.CreateSubKey(RegistryKey)) {
                    key.SetValue("InstallDir", target);
                    if (!string.IsNullOrWhiteSpace(plan.Game)) key.SetValue("GameDir", Path.GetFullPath(plan.Game));
                    key.SetValue("Version", payload.Version ?? "");
                }
            } catch (Exception) { }
            progress(1, report.Updated ? "Liveleek is updated." : "Liveleek is installed.");
            return report;
        }

        internal static HardwareSnapshot DetectHardware(Payload payload) {
            string runtime = payload != null && !string.IsNullOrEmpty(payload.Folder)
                ? Path.Combine(payload.Folder, "bin", "larp.exe") : null;
            if (!string.IsNullOrEmpty(runtime) && File.Exists(runtime)) {
                try {
                    var psi = new ProcessStartInfo(runtime, "gpu-caps") {
                        UseShellExecute = false, CreateNoWindow = true,
                        RedirectStandardOutput = true, RedirectStandardError = true,
                        WorkingDirectory = Path.GetDirectoryName(runtime)
                    };
                    psi.EnvironmentVariables["LARP_LOG"] = "warn";
                    using (var p = Process.Start(psi)) {
                        if (p != null) {
                            var outTask = p.StandardOutput.ReadToEndAsync();
                            var errTask = p.StandardError.ReadToEndAsync();
                            if (p.WaitForExit(15000)) {
                                string text = outTask.Result ?? "";
                                string line = text.Split('\n').Select(l => l.Trim())
                                    .LastOrDefault(l => l.StartsWith("{") && l.EndsWith("}"));
                                if (!string.IsNullOrEmpty(line)) {
                                    string adapter = JsonString(line, "adapter");
                                    int vram = JsonInt(line, "vram_mb");
                                    int bar1 = JsonInt(line, "bar1_mb");
                                    bool gpuUpload = Regex.IsMatch(line, "\"gpu_upload\"\\s*:\\s*true", RegexOptions.IgnoreCase);
                                    if (!string.IsNullOrWhiteSpace(adapter))
                                        return HardwareAdvisor.DetectLocal(adapter, vram, gpuUpload, bar1);
                                }
                            } else { try { p.Kill(); } catch { } }
                        }
                    }
                } catch { }
            }
            return HardwareAdvisor.DetectLocal();
        }

        static int JsonInt(string json, string name) {
            var m = Regex.Match(json ?? "", "\"" + Regex.Escape(name) + "\"\\s*:\\s*(-?\\d+)", RegexOptions.IgnoreCase);
            return m.Success && int.TryParse(m.Groups[1].Value, out int v) ? v : 0;
        }

        internal static void WriteWizardProfile(string target, string gameDir, WizardSelection sel, HardwareSnapshot hw) {
            string path = Path.Combine(target, "liveleek.json");
            string existing = File.Exists(path) ? File.ReadAllText(path) : null;
            string ReadOr(string key, string fallback) {
                string v = existing != null ? JsonString(existing, key) : null;
                return !string.IsNullOrWhiteSpace(v) ? v : fallback;
            }
            string game = !string.IsNullOrWhiteSpace(gameDir) ? Path.GetFullPath(gameDir) : ReadOr("Game", "");
            string cache = ReadOr("Cache", "cache");
            string pipelines = existing != null ? (JsonString(existing, "Pipelines") ?? "") : "";
            string data = ReadOr("Data", "data");
            string logs = ReadOr("Logs", "logs");
            string temp = ReadOr("Temp", "temp");
            string dlssRel = ReadOr("Dlss", "bin/dlss");
            string fsrRel = ReadOr("Fsr", "bin/fsr");
            string controls = ReadOr("Controls", "controls.ini");

            string dlssFull = Path.GetFullPath(Path.IsPathRooted(dlssRel) ? dlssRel : Path.Combine(target, dlssRel));
            string fsrFull = Path.GetFullPath(Path.IsPathRooted(fsrRel) ? fsrRel : Path.Combine(target, fsrRel));
            bool hasDlss = File.Exists(Path.Combine(dlssFull, "nvngx_dlss.dll"));
            bool hasDlssG = File.Exists(Path.Combine(dlssFull, "nvngx_dlssg.dll"));
            bool hasDlssD = File.Exists(Path.Combine(dlssFull, "nvngx_dlssd.dll"));
            bool hasFsr = File.Exists(Path.Combine(fsrFull, "amd_fidelityfx_loader_dx12.dll"));

            var presetCopy = new TargetPreset {
                Id = sel.Preset.Id, Title = sel.Preset.Title, Badge = sel.Preset.Badge, Description = sel.Preset.Description,
                EstMinFps = sel.Preset.EstMinFps, EstMaxFps = sel.Preset.EstMaxFps, TargetBaseFps = sel.Preset.TargetBaseFps,
                Console = sel.Preset.Console, RayTracing = sel.Preset.RayTracing, Resolution = sel.Preset.Resolution,
                TitleCap = sel.Preset.TitleCap,
                Upscaler = sel.Preset.Upscaler == "dlss" && !hasDlss ? (hasFsr ? "fsr" : "off") : sel.Preset.Upscaler,
                Quality = sel.Preset.Quality, DlssPreset = sel.Preset.DlssPreset,
                TexturePressure = sel.Preset.TexturePressure, MipEviction = sel.Preset.MipEviction, Warmup = sel.Preset.Warmup,
                StreamBudget = sel.Preset.StreamBudget, CardBudget = sel.Preset.CardBudget,
                Advanced = new Dictionary<string, string>(sel.Preset.Advanced, StringComparer.OrdinalIgnoreCase)
            };
            var fgCopy = new FrameGenChoice {
                Id = sel.FrameGen.Id, Label = sel.FrameGen.Label,
                FrameGen = sel.FrameGen.Multiplier > 1 && sel.FrameGen.Generator == "dlss" && !hasDlssG ? "off" : sel.FrameGen.FrameGen,
                Generator = sel.FrameGen.Generator,
                Multiplier = sel.FrameGen.Multiplier > 1 && sel.FrameGen.Generator == "dlss" && !hasDlssG ? 1 : sel.FrameGen.Multiplier,
                NeedsDlssG = sel.FrameGen.NeedsDlssG, Note = sel.FrameGen.Note
            };
            var effective = new WizardSelection {
                Preset = presetCopy,
                FrameGen = fgCopy,
                EnableRayReconstruction = sel.EnableRayReconstruction && hasDlssD,
                EnableDeveloperMode = sel.EnableDeveloperMode,
                RefreshHz = sel.RefreshHz,
                MaxFpsLimit = sel.MaxFpsLimit
            };

            string json = HardwareAdvisor.SerializeProfileJson(
                effective, hw, game, cache, pipelines, data, logs, temp, dlssRel, fsrRel, controls);
            if (File.Exists(path)) {
                try { File.Copy(path, path + ".bak", true); } catch { }
            }
            string part = path + ".liveleek-part";
            File.WriteAllText(part, json, new UTF8Encoding(false));
            if (File.Exists(path)) File.Delete(path);
            File.Move(part, path);
        }

        static void CloseCheck(string target) {
            foreach (string name in new[] { "larp", "Liveleek" }) {
                foreach (var p in Process.GetProcessesByName(name)) {
                    using (p) {
                        string path = null;
                        try { path = p.MainModule?.FileName; } catch (Exception) { }
                        if (path != null && Inside(path, target))
                            throw new InvalidOperationException(name == "larp" ? "Close the game first: it is running from this install." : "Close the Liveleek launcher first, then install again.");
                    }
                }
            }
        }

        /// Copies the package into `target`. A file that is already the same is left; one that
        /// differs is moved to a backup folder first; files an older version left in the
        /// package's own folders go to the backup too. Nothing else in the install is touched:
        /// settings, saves, caches, logs, controls and the player's DLLs stay.
        internal static void CopyPackage(string source, string target, Report report, Action<double, string> progress, CancellationToken cancel) {
            string backup = Path.Combine(target, "liveleek-update-backup-" + Guid.NewGuid().ToString("N"));
            var files = Directory.EnumerateFiles(source, "*", SearchOption.AllDirectories)
                .Where(f => !IsScratch(f.Substring(source.TrimEnd('\\').Length + 1))).ToList();
            long total = Math.Max(1, files.Sum(f => new FileInfo(f).Length)), done = 0;
            var wanted = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach (string file in files) {
                cancel.ThrowIfCancellationRequested();
                string rel = file.Substring(source.TrimEnd('\\').Length + 1);
                wanted.Add(rel.Replace('\\', '/'));
                string dest = Path.Combine(target, rel);
                long length = new FileInfo(file).Length;
                progress((double)done / total, (report.Updated ? "Updating " : "Copying ") + rel);
                if (IsPlayerFile(rel) && File.Exists(dest)) {
                    report.PlayerKept++;
                } else if (File.Exists(dest) && new FileInfo(dest).Length == length && Sha256(dest) == Sha256(file)) {
                    report.Kept++;
                } else {
                    if (File.Exists(dest)) {
                        string saved = Path.Combine(backup, rel);
                        Directory.CreateDirectory(Path.GetDirectoryName(saved));
                        File.Copy(dest, saved, true);
                        report.BackupFolder = backup;
                    }
                    Directory.CreateDirectory(Path.GetDirectoryName(dest));
                    string part = dest + ".liveleek-part";
                    File.Copy(file, part, true);
                    if (File.Exists(dest)) File.Delete(dest);
                    File.Move(part, dest);
                    report.Copied++;
                }
                done += length;
            }
            foreach (string folder in PackageFolders) {
                string dir = Path.Combine(target, folder.TrimEnd('/').Replace('/', '\\'));
                if (!Directory.Exists(dir)) continue;
                foreach (string file in Directory.EnumerateFiles(dir, "*", SearchOption.AllDirectories).ToList()) {
                    string rel = file.Substring(target.TrimEnd('\\').Length + 1);
                    if (wanted.Contains(rel.Replace('\\', '/'))) continue;
                    string saved = Path.Combine(backup, rel);
                    Directory.CreateDirectory(Path.GetDirectoryName(saved));
                    File.Move(file, saved);
                    report.BackupFolder = backup;
                    report.Moved++;
                }
            }
            progress(1, "Package files in place.");
        }

        /// Downloads one component into `temp`, checks it, and puts it in place (or runs it).
        static void Fetch(Component c, string temp, string target, Action<double, string> progress, CancellationToken cancel) {
            Directory.CreateDirectory(temp);
            string file = Path.Combine(temp, c.Id + (c.Microsoft ? ".exe" : c.ZipEntry != null ? ".zip" : ".dll"));
            Download(c.Url, file, c.Size, (f, mb) => progress(f * 0.9, "Downloading " + c.Title + "… " + mb), cancel);
            progress(0.92, "Checking " + c.Title + "…");
            if (c.BlobSha1 != null) {
                if (new FileInfo(file).Length != c.Size || GitBlobSha1(file) != c.BlobSha1)
                    throw new InvalidDataException("the download does not match NVIDIA's published file; it was not installed.");
                Place(file, c.Destination);
                if (c.Id.StartsWith("dlss", StringComparison.Ordinal)) DlssLicense(temp, Path.GetDirectoryName(c.Destination), cancel);
            } else if (c.Sha256 != null) {
                if (Sha256(file) != c.Sha256) throw new InvalidDataException("the download does not match its published SHA-256; it was not installed.");
                using (var zip = ZipFile.OpenRead(file)) {
                    var entry = zip.Entries.FirstOrDefault(e => string.Equals(e.Name, c.ZipEntry, StringComparison.OrdinalIgnoreCase));
                    if (entry == null) throw new InvalidDataException(c.ZipEntry + " is not in the download.");
                    string unpacked = Path.Combine(temp, c.Id + "-" + c.ZipEntry);
                    entry.ExtractToFile(unpacked, true);
                    Place(unpacked, c.Destination);
                    var license = zip.Entries.FirstOrDefault(e => string.Equals(e.Name, "LICENSE.txt", StringComparison.OrdinalIgnoreCase));
                    if (license != null) license.ExtractToFile(Path.Combine(Path.GetDirectoryName(c.Destination), "SDL3.LICENSE.txt"), true);
                }
            } else if (c.Microsoft) {
                if (!Native.SignedByMicrosoft(file)) throw new InvalidDataException("the installer is not signed by Microsoft; it was not run.");
                progress(0.95, "Installing " + c.Title + " (Windows may ask for permission)…");
                var start = new ProcessStartInfo(file, c.Arguments) { UseShellExecute = true, WorkingDirectory = temp };
                using (var p = Process.Start(start)) {
                    if (p == null) throw new InvalidOperationException("its installer did not start.");
                    while (!p.WaitForExit(250)) cancel.ThrowIfCancellationRequested();
                    // 1638: a newer one is already installed; 3010: installed, restart pending.
                    if (p.ExitCode != 0 && p.ExitCode != 1638 && p.ExitCode != 3010)
                        throw new InvalidOperationException("its installer ended with code " + p.ExitCode + ".");
                }
            }
            progress(1, c.Title + " ready.");
        }

        static void DlssLicense(string temp, string folder, CancellationToken cancel) {
            string dest = Path.Combine(folder, "nvngx_dlss.license.txt");
            if (File.Exists(dest)) return;
            string file = Path.Combine(temp, "dlss-license.txt");
            Download(DlssRaw + "LICENSE.txt", file, 26620, (f, mb) => { }, cancel);
            if (new FileInfo(file).Length == 26620 && GitBlobSha1(file) == "80756566d773cdac55179c5ae16c4495df7f73b5") Place(file, dest);
        }

        static void Place(string file, string dest) {
            Directory.CreateDirectory(Path.GetDirectoryName(dest));
            string part = dest + ".liveleek-part";
            File.Copy(file, part, true);
            if (File.Exists(dest)) File.Delete(dest);
            File.Move(part, dest);
        }

        static void Download(string url, string file, long expected, Action<double, string> progress, CancellationToken cancel) {
            using (var response = Http.GetAsync(url, HttpCompletionOption.ResponseHeadersRead, cancel).GetAwaiter().GetResult()) {
                response.EnsureSuccessStatusCode();
                long total = response.Content.Headers.ContentLength ?? expected;
                using (var input = response.Content.ReadAsStreamAsync().GetAwaiter().GetResult())
                using (var output = File.Create(file)) {
                    var buffer = new byte[1 << 16]; long done = 0; int n;
                    while ((n = input.ReadAsync(buffer, 0, buffer.Length, cancel).GetAwaiter().GetResult()) > 0) {
                        output.Write(buffer, 0, n);
                        done += n;
                        progress(total > 0 ? Math.Min(1, (double)done / total) : 0, (done >> 20) + " of " + Math.Max(1, total >> 20) + " MB");
                    }
                }
            }
        }
    }
}
