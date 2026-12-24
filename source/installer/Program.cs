using System;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading;
using System.Windows.Forms;

namespace LiveleekSetup {
    internal static class Program {
        [STAThread]
        static int Main(string[] args) {
            if (args.Length == 2 && args[0] == "--self-test") {
                try { SelfTest.Run(args[1]); return 0; }
                catch (Exception e) { File.WriteAllText(args[1], "FAIL: " + e); return 1; }
            }
            Application.EnableVisualStyles();
            // A player should see what went wrong, not a window that vanishes.
            Application.SetUnhandledExceptionMode(UnhandledExceptionMode.CatchException);
            Application.ThreadException += (s, e) => Fail(e.Exception);
            AppDomain.CurrentDomain.UnhandledException += (s, e) => Fail(e.ExceptionObject as Exception);
            Application.SetCompatibleTextRenderingDefault(false);
            string here = AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\');
            var payload = Engine.FindPayload(here);
            if (payload == null) {
                MessageBox.Show(
                    "Setup could not find the Liveleek files next to it.\n\n" +
                    "Extract the whole Liveleek FULL ZIP first (right-click it → Extract All…), then run \"Install Liveleek.exe\" " +
                    "from the extracted folder. It needs the \"Liveleek\" folder that sits beside it.",
                    "Liveleek Setup", MessageBoxButtons.OK, MessageBoxIcon.Information);
                return 1;
            }
            // Design previews: --preview <folder> renders every step to PNGs without installing.
            if (args.Length == 2 && args[0] == "--preview") {
                using (var form = new SetupForm(payload)) form.Preview(args[1]);
                return 0;
            }
            Application.Run(new SetupForm(payload));
            return 0;
        }

        static void Fail(Exception e) {
            MessageBox.Show("Setup hit an error it did not expect and has to stop:\n\n" + (e?.GetBaseException().Message ?? "unknown error") +
                "\n\nFiles already copied stay where they are. Run Setup again, or extract the ZIP by hand as before.",
                "Liveleek Setup", MessageBoxButtons.OK, MessageBoxIcon.Error);
            Environment.Exit(1);
        }
    }

    /// Offline checks run by Build.ps1: hashes, version handling, the settings reader, folder
    /// rules, and a fresh install then an update of a fake package in a temp folder.
    internal static class SelfTest {
        static void Check(bool ok, string what) { if (!ok) throw new InvalidOperationException(what); }

        internal static void Run(string report) {
            string root = Path.Combine(Path.GetTempPath(), "liveleek-setup-test-" + Guid.NewGuid().ToString("N"));
            try {
                Directory.CreateDirectory(root);
                // Git's blob name of "hello\n" is ce013625030ba8dba906f756967f9e9ca394464a.
                string hello = Path.Combine(root, "hello.txt");
                File.WriteAllText(hello, "hello\n", new UTF8Encoding(false));
                Check(Engine.GitBlobSha1(hello) == "ce013625030ba8dba906f756967f9e9ca394464a", "git blob hash");
                Check(Engine.Sha256(hello) == "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03", "sha256");

                Check(SetupForm.Numbers("1.3.14.kangaroo").SequenceEqual(new[] { 1, 3, 14 }), "version numbers");
                Check(Engine.JsonString("{\"Game\":\"F:\\\\Games\\\\GTA \\\"6\\\"\",\"Dlss\":\"bin/dlss\"}", "Game") == "F:\\Games\\GTA \"6\"", "settings JSON string");
                Check(Engine.JsonString("{\"dlss\": \"D:/x\"}", "Dlss") == "D:/x", "settings JSON key case");
                Check(Engine.JsonString("{}", "Game") == null, "settings JSON missing key");

                // A fake game and package.
                string game = Path.Combine(root, "Game");
                Directory.CreateDirectory(game);
                File.WriteAllText(Path.Combine(game, Engine.GameName), "x");
                string pkg = Path.Combine(root, "zip", "Liveleek");
                Write(pkg, "Liveleek.exe", "launcher v2");
                Write(pkg, "BUILD.txt", "Liveleek 1.3.15.kangaroo\nnotes");
                Write(pkg, "bin/larp.exe", "runtime v2");
                Write(pkg, "bin/shader-replace/a.dxil", "shader a v2");
                Write(pkg, "licenses/x.txt", "license");
                Write(pkg, "liveleek.json", "{\"Game\":\"package default\"}");
                Write(pkg, "bin/dlss/nvngx_dlss.dll", "package dll");
                Write(pkg, "temp/liveleek-update-x/junk.bin", "junk");
                var payload = Engine.FindPayload(Path.Combine(root, "zip"));
                Check(payload != null && payload.Version == "1.3.15.kangaroo" && !payload.HasSdl && !payload.HasVcRuntime, "payload found");
                Check(Engine.FindPayload(root) == null, "no payload without its folder");

                string target = Engine.DefaultTarget(game);
                Check(Engine.CheckTarget(target, game, payload) == null, "default install folder accepted");
                Check(Engine.CheckTarget(game, game, payload) != null, "game folder itself refused");
                Check(Engine.CheckTarget(Path.Combine(root, "zip", "Liveleek", "x"), game, payload) != null, "inside the package refused");
                Check(Engine.CheckTarget(@"C:\", game, payload) != null, "drive root refused");

                // Fresh install.
                var fresh = new Engine.Report();
                Engine.CopyPackage(pkg, target, fresh, (f, l) => { }, CancellationToken.None);
                Check(fresh.Copied == 7 && fresh.Kept == 0 && fresh.PlayerKept == 0 && fresh.BackupFolder == null, "fresh copy");
                Check(!Directory.Exists(Path.Combine(target, "temp")), "package temp folder not copied");
                Check(Engine.IsInstall(target) && Engine.VersionOf(target) == "1.3.15.kangaroo", "installed version");

                // The player's files, an older package with a stale shader, then setup again.
                Write(target, "liveleek.json", "{\"Game\":\"" + game.Replace("\\", "\\\\") + "\",\"Dlss\":\"bin/dlss\"}");
                Write(target, "bin/dlss/nvngx_dlss.dll", "player's dll");
                Write(target, "cache/pipelines/p.bin", "cache");
                Write(target, "bin/shader-replace/old.dxil", "stale");
                Write(target, "bin/larp.exe", "runtime v1");
                var update = new Engine.Report { Updated = true };
                Engine.CopyPackage(pkg, target, update, (f, l) => { }, CancellationToken.None);
                Check(update.Copied == 1 && update.Kept == 4 && update.PlayerKept == 2 && update.Moved == 1, "update counts");
                Check(File.ReadAllText(Path.Combine(target, "liveleek.json")).Contains(game.Replace("\\", "\\\\")), "player's settings not replaced by the package's");
                Check(File.ReadAllText(Path.Combine(target, "bin", "larp.exe")) == "runtime v2", "runtime updated");
                Check(File.ReadAllText(Path.Combine(update.BackupFolder, "bin", "larp.exe")) == "runtime v1", "old runtime backed up");
                Check(File.Exists(Path.Combine(update.BackupFolder, "bin", "shader-replace", "old.dxil")) &&
                      !File.Exists(Path.Combine(target, "bin", "shader-replace", "old.dxil")), "stale shader moved to the backup");
                Check(File.ReadAllText(Path.Combine(target, "bin", "dlss", "nvngx_dlss.dll")) == "player's dll", "player's DLL kept");
                Check(File.Exists(Path.Combine(target, "cache", "pipelines", "p.bin")) && File.Exists(Path.Combine(target, "liveleek.json")), "player's files kept");
                Check(Engine.Same(Engine.GameOfInstall(target), game), "game read from saved settings");
                Check(Engine.Same(Engine.DlssFolder(target), Path.Combine(target, "bin", "dlss")), "DLSS folder from settings");
                Check(!File.Exists(Path.Combine(target, "bin", "larp.exe.liveleek-part")), "no partial files left");

                var catalog = Engine.Catalog(payload, target);
                var sr = catalog.Single(c => c.Id == "dlss");
                Check(sr.Present == "Your copy is kept" && !sr.Selected, "a DLSS DLL of the player's is kept");
                Check(catalog.All(c => c.Url.StartsWith("https://", StringComparison.Ordinal)), "downloads over HTTPS");
                var vc = catalog.Single(c => c.Id == "vcredist");
                Check(vc.Default && vc.Detail.Contains("does not carry"), "VC++ runtime offered when the package lacks its DLLs");
                Check(catalog.Where(c => !c.Microsoft).All(c => c.BlobSha1 != null || c.Sha256 != null), "every non-Microsoft download is pinned");

                // Hardware Wizard classification, GTX 10-series warning, Extras pre-selection, and profile generation.
                var rtx5070 = LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce RTX 5070", 12288, true, 12288, "AMD Ryzen 7 5800X3D", 16, 64, 3440, 1440, 170, true);
                var rec5070 = LiveleekHardware.HardwareAdvisor.Recommend(rtx5070);
                Check(rec5070.Presets.Any(p => p.TargetBaseFps == 60) && rec5070.Presets.Any(p => p.TargetBaseFps == 30), "RTX 5070 wizard offers 60 and 30 base FPS options");
                var sel5070 = new LiveleekHardware.WizardSelection {
                    Preset = rec5070.Presets[0],
                    FrameGen = rec5070.FrameGenChoices.First(f => f.FrameGen == "4x"),
                    EnableRayReconstruction = true, RefreshHz = "170", MaxFpsLimit = "Off"
                };
                var wizCatalog = Engine.Catalog(payload, Path.Combine(root, "fresh-extras"), sel5070);
                Check(wizCatalog.Single(c => c.Id == "dlss").Selected && wizCatalog.Single(c => c.Id == "dlssg").Selected && wizCatalog.Single(c => c.Id == "dlssd").Selected, "wizard selects matching DLSS/DLSS-G/DLSS-D extras");
                Engine.WriteWizardProfile(target, game, sel5070, rtx5070);
                string writtenJson = File.ReadAllText(Path.Combine(target, "liveleek.json"));
                Check(writtenJson.Contains("\"LARP_RT_OMM_REPLACE\": \"1\"") && writtenJson.Contains("\"LARP_SHADER_D2\": \"1\""), "wizard writes 1.3.43 advanced switches");
                Check(Engine.Same(Engine.GameOfInstall(target), game), "wizard preserves game folder");
                Check(File.Exists(Path.Combine(target, "liveleek.json.bak")), "wizard backs up previous liveleek.json");

                var gtx1060 = LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce GTX 1060 6GB", 6144, false, 256, "Intel Core i5-6600K", 4, 16, 1920, 1080, 60, false);
                var rec1060 = LiveleekHardware.HardwareAdvisor.Recommend(gtx1060);
                Check(gtx1060.IsLegacyWarningGpu && gtx1060.WarningMessage.Contains("GTX 10-series"), "GTX 1060 shows legacy warning");
                Check(!rec1060.Presets[0].RayTracing && rec1060.Presets[0].Upscaler == "fsr" && rec1060.Presets[0].Advanced["LARP_ALLOW_NO_RT"] == "1", "GTX 1060 disables RT and enables low-end fallback");

                // Every step at every display scaling, with a new card, an old one, and one with every warning.
                var worst = LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce GTX 1650 SUPER", 4096, false, 256, "Intel(R) Core(TM) i5-3570K CPU @ 3.40GHz", 4, 8, 1920, 1080, 60, false);
                var misfits = new[] { 0.8f, 1f, 1.25f, 1.5f, 1.75f, 2f, 2.25f, 2.5f, 3f, 3.5f }.SelectMany(s =>
                    SetupForm.Check(payload, s, new[] { rtx5070, gtx1060, worst }, Environment.GetEnvironmentVariable("LIVELEEK_SETUP_PICTURES"))).ToList();
                Check(misfits.Count == 0, "the window's layout:\n" + string.Join("\n", misfits.Distinct()));
                Check(Dpi.For(96, new Size(1920, 1040)) == 1 && Dpi.For(144, new Size(2560, 1400)) == 1.5f && Dpi.For(288, new Size(3840, 2100)) < 3 && Dpi.For(288, new Size(3840, 2100)) * Dpi.Height <= 2100 && Dpi.For(144, new Size(1366, 728)) * Dpi.Width <= 1366, "the scale for a screen");

                File.WriteAllText(report, "PASS: installer hashes, versions, settings reader, folder rules, fresh install, in-place update, hardware optimization wizard, and every step from 80 to 350 % display scaling.");
            } finally {
                try { Directory.Delete(root, true); } catch (Exception) { }
            }
        }

        static void Write(string root, string rel, string text) {
            string path = Path.Combine(root, rel.Replace('/', '\\'));
            Directory.CreateDirectory(Path.GetDirectoryName(path));
            File.WriteAllText(path, text, new UTF8Encoding(false));
        }
    }
}
