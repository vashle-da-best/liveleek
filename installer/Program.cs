using System;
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
            // Release-file signing, for the developer (SIGNING.md). Results go to files, as Setup
            // is a window program with no console:
            //   --new-release-key <private key file> <name>      also writes <file>.pub.txt
            //   --sign-release <private key file> <release.json> <signed file>
            // An error is written to <last argument>.error.txt and the exit code is 1.
            if (args.Length == 3 && args[0] == "--new-release-key") {
                try {
                    if (File.Exists(args[1])) throw new IOException(args[1] + " exists already; Setup never overwrites a private key.");
                    string text = ReleaseKey.NewPrivate(args[2], out var key);
                    using (var file = new FileStream(args[1], FileMode.CreateNew, FileAccess.Write))
                    using (var w = new StreamWriter(file, new UTF8Encoding(false))) w.Write(text);
                    File.WriteAllText(args[1] + ".pub.txt", key.PublicLine + Environment.NewLine, new UTF8Encoding(false));
                    return 0;
                } catch (Exception e) { File.WriteAllText(args[1] + ".error.txt", e.GetBaseException().Message); return 1; }
            }
            if (args.Length == 4 && args[0] == "--sign-release") {
                try {
                    string signed = Releases.SignReleaseFile(File.ReadAllText(args[1]), File.ReadAllText(args[2]));
                    File.WriteAllText(args[3], signed, new UTF8Encoding(false));
                    return 0;
                } catch (Exception e) { File.WriteAllText(args[3] + ".error.txt", e.GetBaseException().Message); return 1; }
            }
            // --check-release-file <release file> <report>: the file as players' Setups check it
            // (built-in keys only), without downloading anything.
            if (args.Length == 3 && args[0] == "--check-release-file") {
                try {
                    var r = Releases.ReadReleaseFile(args[1]);
                    File.WriteAllText(args[2], "OK signed by " + r.Signer + "\n" + r.Version + "\n" + r.ZipName + "\n" + r.Size + " bytes\nsha256 " + r.Sha256 + "\n" + string.Join("\n", r.Urls));
                    return 0;
                } catch (Exception e) { File.WriteAllText(args[2], "FAIL: " + e.GetBaseException().Message); return 1; }
            }
            // --check-release <report>: GitHub's latest release as Setup reads it (no download).
            if (args.Length == 2 && args[0] == "--check-release") {
                try {
                    var r = Releases.Latest(TimeSpan.FromSeconds(20));
                    File.WriteAllText(args[1], "OK " + r.Version + "\n" + r.ZipName + "\n" + r.Size + " bytes\nsha256 " + r.Sha256 + "\n" + r.Urls[0] + "\n" + r.ShaUrl);
                    return 0;
                } catch (Exception e) { File.WriteAllText(args[1], "FAIL: " + e.GetBaseException().Message); return 1; }
            }
            Application.EnableVisualStyles();
            // A player should see what went wrong, not a window that vanishes.
            Application.SetUnhandledExceptionMode(UnhandledExceptionMode.CatchException);
            Application.ThreadException += (s, e) => Fail(e.Exception);
            AppDomain.CurrentDomain.UnhandledException += (s, e) => Fail(e.ExceptionObject as Exception);
            Application.SetCompatibleTextRenderingDefault(false);
            string here = AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\');
            // Setup 2.0 downloads the release itself; a Liveleek folder beside it (an extracted
            // FULL ZIP, as Setup 1.x needed) is still used when GitHub is out of reach.
            var payload = Engine.FindPayload(here);
            // Design previews: --preview <folder> renders every step to PNGs without installing
            // or touching the network: once with a sample GitHub release, once as if offline.
            if (args.Length == 2 && args[0] == "--preview") {
                var sample = new ReleaseInfo {
                    Version = "1.3.23.wallaby", ZipName = "Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip", Size = 88 << 20,
                    Sha256 = new string('0', 64), Origin = "GitHub (" + Releases.Repository + ")",
                };
                sample.Urls.Add("https://github.com/" + Releases.Repository + "/releases/download/1.3.23.wallaby/" + sample.ZipName);
                using (var form = new SetupForm(null, here)) form.Preview(args[1], sample);
                using (var form = new SetupForm(null, here)) form.Preview(args[1], null);
                return 0;
            }
            Application.Run(new SetupForm(payload, here));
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
                // WebView2 and the VC++ runtime are required: no switch, installed when missing, after
                // the player accepts Microsoft's terms (both linked); the optional ones stay optional.
                foreach (string id in new[] { "webview2", "vcredist" }) {
                    var req = catalog.Single(c => c.Id == id);
                    Check(req.Required && req.Microsoft && req.Terms != null && req.Terms.StartsWith("https://", StringComparison.Ordinal), id + " is required with license terms");
                    Check(req.Selected == (req.Present == null), id + " is installed exactly when missing");
                }
                Check(catalog.Where(c => !c.Required).All(c => c.Terms == null), "only the required runtimes ask for terms");
                Check(catalog.Skip(catalog.Count - 2).All(c => c.Required), "required runtimes listed last, above their terms");
                var fake = new[] {
                    new Component { Id = "a", Required = true, Present = "Installed" },
                    new Component { Id = "b", Required = true },
                    new Component { Id = "c" } };
                Check(Engine.RequiredToInstall(fake).Select(c => c.Id).SequenceEqual(new[] { "b" }), "terms asked only for required runtimes Setup installs");

                TestReleases(root);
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

                File.WriteAllText(report, "PASS: installer hashes, versions, settings reader, folder rules, fresh install and in-place update, " +
                    "hardware optimization wizard, required runtimes and their terms, GitHub release parsing, signed release files (tampering, untrusted and forged keys refused), " +
                    "ZIP checks and unpacking.\r\n" + ReleaseKey.Trusted.Count + " trusted release-file signing key(s)" +
                    (ReleaseKey.Trusted.Count == 0 ? ": this Setup cannot use release files until one is added to release-keys.txt." : ": " + string.Join(", ", ReleaseKey.Trusted.Select(k => k.Name + " (" + k.Id + ")")) + "."));
            } finally {
                try { Directory.Delete(root, true); } catch (Exception) { }
            }
        }

        /// GitHub's release JSON, the fallback release file, the .sha256 reader, the ZIP's checks
        /// and unpacking (no network: the download itself is checked by Releases.Verify).
        static void TestReleases(string root) {
            string hash = new string('a', 64);
            string gh = "{\"tag_name\":\"1.3.23.wallaby\",\"draft\":false,\"body\":\"notes\",\"assets\":[" +
                "{\"name\":\"Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip\",\"size\":1234,\"digest\":\"sha256:" + hash + "\"," +
                "\"browser_download_url\":\"https://github.com/vashle-da-best/liveleek/releases/download/1.3.23.wallaby/Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip\"}," +
                "{\"name\":\"Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip.sha256\",\"size\":90,\"digest\":null," +
                "\"browser_download_url\":\"https://github.com/vashle-da-best/liveleek/releases/download/1.3.23.wallaby/Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip.sha256\"}," +
                "{\"name\":\"Liveleek-Windows-x64-1.3.23.wallaby-UPDATE.zip\",\"size\":99,\"digest\":\"sha256:" + hash + "\"," +
                "\"browser_download_url\":\"https://github.com/vashle-da-best/liveleek/releases/download/1.3.23.wallaby/Liveleek-Windows-x64-1.3.23.wallaby-UPDATE.zip\"}]}";
            var r = Releases.ParseGitHub(gh);
            Check(r != null && r.Version == "1.3.23.wallaby" && r.Size == 1234 && r.Sha256 == hash && r.Urls.Count == 1 &&
                r.Urls[0].EndsWith("-FULL.zip", StringComparison.Ordinal) && r.ShaUrl.EndsWith(".sha256", StringComparison.Ordinal) && !r.FromFile, "GitHub release read");
            Check(Releases.ParseGitHub(gh.Replace("https://github.com/vashle-da-best/liveleek/releases/download/1.3.23.wallaby/Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip\"", "https://example.com/x-FULL.zip\"")) == null, "GitHub release on another host refused");
            Check(Releases.ParseGitHub(gh.Replace("sha256:" + hash + "\",\"browser_download_url\":\"https://github.com/vashle-da-best/liveleek/releases/download/1.3.23.wallaby/Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip\"",
                "null,\"browser_download_url\":\"https://github.com/vashle-da-best/liveleek/releases/download/1.3.23.wallaby/Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip\"")) == null, "GitHub release without a digest refused");
            Check(Releases.ParseGitHub(gh.Replace("\"draft\":false", "\"draft\":true")) == null, "draft release refused");
            Check(Releases.ParseGitHub("not json") == null && Releases.ParseGitHub("[]") == null, "bad GitHub JSON refused");

            // Signed release files: two throwaway keys, one trusted by this test and one not.
            string ownPrivate = ReleaseKey.NewPrivate("Test developer", out var own);
            ReleaseKey.NewPrivate("Someone else", out var other);
            string strangerPrivate = ReleaseKey.NewPrivate("Stranger", out var stranger);
            var trusted = ReleaseKey.ParseTrusted("# comment\n\n" + own.PublicLine + "\r\n" + other.PublicLine + "\n");
            Check(trusted.Count == 2 && trusted[0].Id == own.Id && trusted[0].Name == "Test developer" && own.Id.Length == 16, "release-keys.txt read");
            Check(ReleaseKey.ReadPrivate(ownPrivate, out var probe).Id == own.Id, "private key file read back"); probe.Dispose();
            bool damagedKey;
            try { ReleaseKey.ReadPrivate(ownPrivate.Replace("d " , "d A"), out var bad2); bad2?.Dispose(); damagedKey = false; } catch (Exception) { damagedKey = true; }
            Check(damagedKey, "damaged private key refused");
            Func<string, bool> badKeys = text => { try { ReleaseKey.ParseTrusted(text); return false; } catch (InvalidDataException) { return true; } };
            Check(badKeys("P-256 notbase64 x") && badKeys("RSA " + own.PublicLine.Split(' ')[1]) && badKeys("P-256 AAAA short"), "bad release-keys.txt lines refused");
            Check(ReleaseKey.ParseTrusted(BuiltInKeys()).Count == ReleaseKey.Trusted.Count, "built-in release-keys.txt parses");

            string inner = "{\"product\":\"Liveleek\",\"version\":\"1.3.23.wallaby\",\"notes\":\"mirror \\u2713\",\"published\":\"2026-12-14T01:30:00Z\",\"extra\":{\"later\":true}," +
                "\"full\":{\"name\":\"Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip\",\"size\":87987319,\"sha256\":\"" + hash.ToUpperInvariant() + "\"," +
                "\"urls\":[\"https://mirror.example/a/Liveleek-FULL.zip\",\"https://second.example/b.zip\"]}}";
            string file = Releases.SignReleaseFile(ownPrivate, inner);
            var f = Releases.ParseReleaseFile(file, "liveleek-release.json", trusted);
            Check(f.Version == "1.3.23.wallaby" && f.Size == 87987319 && f.Sha256 == hash && f.Urls.Count == 2 && f.FromFile && f.ShaUrl == null &&
                f.Signer == "Test developer" && f.Published == "2026-12-14T01:30:00Z" && f.Notes == "mirror \u2713" &&
                f.Hosts.SequenceEqual(new[] { "mirror.example", "second.example" }), "signed release file read (unknown fields ignored)");
            Func<string, string> why = json => { try { Releases.ParseReleaseFile(json, "x.json", trusted); return null; } catch (InvalidDataException e) { return e.Message; } };
            // Tampering: any change to the signed text, a mirror swapped, a hash swapped.
            Check(why(file.Replace("mirror.example", "evil.example"))?.Contains("does not match") == true, "changed URL breaks the signature");
            Check(why(file.Replace(hash.ToUpperInvariant(), new string('b', 64)))?.Contains("does not match") == true, "changed hash breaks the signature");
            Check(why(file.Replace("1.3.23.wallaby\\\",\\\"notes", "1.3.99.wallaby\\\",\\\"notes")) != null, "changed version breaks the signature");
            // Not trusted, not signed, signed by someone else claiming a trusted id.
            Check(why(Releases.SignReleaseFile(strangerPrivate, inner))?.Contains("does not trust") == true, "release file from an untrusted key refused");
            var unsigned = System.Text.RegularExpressions.Regex.Replace(file, "\"signature\": \"[^\"]*\"", "\"signature\": \"\"");
            Check(why(unsigned)?.Contains("not signed") == true, "unsigned release file refused");
            string forged = Releases.SignReleaseFile(strangerPrivate, inner).Replace(stranger.Id, own.Id);
            Check(why(forged)?.Contains("does not match") == true, "another key's signature under a trusted id refused");
            Check(why(file.Replace("\"format\": 1", "\"format\": 2"))?.Contains("newer") == true, "newer format refused");
            Check(why(file.Replace("\"format\": 1,", "")) != null, "no format refused");
            Check(why("{]") != null, "not JSON refused");
            bool noKeys;
            try { Releases.ParseReleaseFile(file, "x.json", new ReleaseKey[0]); noKeys = false; } catch (InvalidDataException e) { noKeys = e.Message.Contains("trusts no"); }
            Check(noKeys, "a Setup with no keys refuses every release file");
            // The release's own rules still hold under a good signature.
            Func<string, bool> refused = changed => { try { Releases.SignReleaseFile(ownPrivate, changed); return false; } catch (InvalidDataException) { return true; } };
            Check(refused(inner.Replace("https://second.example", "http://second.example")), "release file: plain http refused");
            Check(refused(inner.Replace(hash.ToUpperInvariant(), "abc")), "release file: short sha256 refused");
            Check(refused(inner.Replace("\"size\":87987319", "\"size\":0")), "release file: no size refused");
            Check(refused(inner.Replace("Liveleek-Windows-x64-1.3.23.wallaby-FULL.zip\",\"size", "..\\\\evil.zip\",\"size")), "release file: path in the ZIP name refused");
            Check(refused(inner.Replace("\"product\":\"Liveleek\"", "\"product\":\"Other\"")), "release file: other product refused");
            Check(refused(inner.Replace("[\"https://mirror.example/a/Liveleek-FULL.zip\",\"https://second.example/b.zip\"]", "[]")), "release file: no URLs refused");

            Check(Releases.ShaFile(hash.ToUpperInvariant() + "  Liveleek-FULL.zip\r\n") == hash && Releases.ShaFile("none") == null, ".sha256 file read");

            // A FULL ZIP: only its Liveleek\ folder is unpacked; its size and SHA-256 are checked.
            string zip = Path.Combine(root, "release.zip");
            using (var archive = System.IO.Compression.ZipFile.Open(zip, System.IO.Compression.ZipArchiveMode.Create)) {
                foreach (var (name, text) in new[] { ("Liveleek/Liveleek.exe", "launcher"), ("Liveleek/bin/larp.exe", "runtime"),
                        ("Liveleek/BUILD.txt", "Liveleek 1.3.23.wallaby"), ("Install Liveleek.exe", "old setup"), ("RELEASE-NOTES.md", "notes") }) {
                    using (var w = new StreamWriter(archive.CreateEntry(name).Open())) w.Write(text);
                }
            }
            var good = new ReleaseInfo { Size = new FileInfo(zip).Length, Sha256 = Engine.Sha256(zip) };
            Releases.Verify(zip, good);
            Func<ReleaseInfo, bool> bad = info => { try { Releases.Verify(zip, info); return false; } catch (InvalidDataException) { return true; } };
            Check(bad(new ReleaseInfo { Size = good.Size + 1, Sha256 = good.Sha256 }), "wrong ZIP size refused");
            Check(bad(new ReleaseInfo { Size = good.Size, Sha256 = hash }), "wrong ZIP SHA-256 refused");
            string unpacked = Path.Combine(root, "unpacked");
            Releases.Unpack(zip, unpacked, CancellationToken.None);
            var p = Engine.FindPayload(unpacked);
            Check(p != null && p.Version == "1.3.23.wallaby" && !File.Exists(Path.Combine(unpacked, "Install Liveleek.exe")), "release ZIP unpacked to a payload");
            string slip = Path.Combine(root, "slip.zip");
            using (var archive = System.IO.Compression.ZipFile.Open(slip, System.IO.Compression.ZipArchiveMode.Create))
                using (var w = new StreamWriter(archive.CreateEntry("Liveleek/../../outside.txt").Open())) w.Write("x");
            bool slipped;
            try { Releases.Unpack(slip, Path.Combine(root, "slip"), CancellationToken.None); slipped = true; } catch (InvalidDataException) { slipped = false; }
            Check(!slipped && !File.Exists(Path.Combine(root, "outside.txt")), "ZIP entry outside its folder refused");

            Check(SetupForm.Newer("1.3.23.wallaby", "1.3.14.kangaroo") && !SetupForm.Newer("1.3.14.kangaroo", "1.3.23.wallaby") && SetupForm.Numbers("v1.3.23").Length == 3, "release versions compared");
        }

        static string BuiltInKeys() {
            using (var s = typeof(SelfTest).Assembly.GetManifestResourceStream("LiveleekSetup.release-keys.txt"))
                return s == null ? "" : new StreamReader(s).ReadToEnd();
        }

        static void Write(string root, string rel, string text) {
            string path = Path.Combine(root, rel.Replace('/', '\\'));
            Directory.CreateDirectory(Path.GetDirectoryName(path));
            File.WriteAllText(path, text, new UTF8Encoding(false));
        }
    }
}
