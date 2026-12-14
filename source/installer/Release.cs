using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net.Http;
using System.Text.RegularExpressions;
using System.Threading;
using System.Web.Script.Serialization;

namespace LiveleekSetup {
    /// A Liveleek release Setup can install: its FULL ZIP, where to fetch it from, and the SHA-256
    /// the download must have. From GitHub's latest release, or from a release file (below) when
    /// GitHub cannot be reached.
    internal sealed class ReleaseInfo {
        public string Version, Notes, ZipName, Sha256;
        public long Size;
        /// Tried in order until one serves a file with the right SHA-256.
        public List<string> Urls = new List<string>();
        /// GitHub's published "<hash>  <name>" file, checked against GitHub's own digest first.
        public string ShaUrl;
        /// Where it came from, for the player: "GitHub (owner/repo)" or the release file's name.
        public string Origin;
        public bool FromFile;
        /// A release file's signing key's name (release-keys.txt), and when it says it was published.
        public string Signer, Published;
        /// The hosts the ZIP is fetched from, for the player to see before a release file is used.
        public IEnumerable<string> Hosts => Urls.Select(u => new Uri(u).Host).Distinct(StringComparer.OrdinalIgnoreCase);
    }

    /// Finding and fetching a release. Setup no longer needs the Liveleek folder beside it: it
    /// checks GitHub's latest release when it opens and downloads the FULL ZIP itself.
    ///
    /// The release file ("liveleek-release.json", format 1) is the fallback for when GitHub is
    /// unreachable, taken down or compromised: the developer publishes it anywhere (a mirror, a
    /// Discord post, a USB stick) and the player loads it in Setup. It is signed: Setup uses it
    /// only if its signature checks against a public key built into Setup (release-keys.txt), so
    /// nobody without the developer's private key can make one Setup accepts. SIGNING.md says
    /// how to make keys and sign, and how a fork uses its own. The layout is fixed so old Setups
    /// keep reading new files:
    ///
    ///   {
    ///     "format": 1,
    ///     "key": "16 hex digits: the signing key's id",
    ///     "release": "{\"product\":\"Liveleek\",\"version\":\"1.3.23.wallaby\",\"notes\":\"...\",
    ///                  \"published\":\"2026-12-14T01:30:00Z\",\"full\":{\"name\":\"...-FULL.zip\",
    ///                  \"size\":87987319,\"sha256\":\"64 hex digits\",\"urls\":[\"https://...\"]}}",
    ///     "signature": "base64 of the ECDSA P-256 / SHA-256 signature (r||s, 64 bytes)"
    ///   }
    ///
    /// "release" is a string holding the release's JSON: the signature covers that string's
    /// exact UTF-8 bytes, so no JSON re-encoding can change what was signed. Every URL must be
    /// https; the ZIP is used only if its size and SHA-256 match. Unknown fields are ignored,
    /// so later formats can add fields without breaking this Setup.
    internal static class Releases {
        internal const string Repository = "vashle-da-best/liveleek";
        const string Api = "https://api.github.com/repos/" + Repository + "/releases/latest";
        const string Downloads = "https://github.com/" + Repository + "/releases/download/";
        internal const int ReleaseFileFormat = 1;
        /// A release file is small; anything bigger is not one.
        internal const long ReleaseFileMost = 1 << 20;

        static readonly Regex Digest = new Regex(@"\A[0-9a-fA-F]{64}\z", RegexOptions.CultureInvariant);
        internal static bool ValidSha256(string s) { return s != null && Digest.IsMatch(s); }

        static readonly HttpClient Http = MakeClient();
        static HttpClient MakeClient() {
            System.Net.ServicePointManager.SecurityProtocol |= System.Net.SecurityProtocolType.Tls12;
            var client = new HttpClient { Timeout = TimeSpan.FromMinutes(30) };
            // A generic client name only: nothing about the player or the PC.
            client.DefaultRequestHeaders.UserAgent.ParseAdd("Liveleek-Setup");
            return client;
        }

        // ---------------------------------------------------------------- finding a release

        /// GitHub's latest release, or an exception saying why not (offline, rate-limited, gone).
        internal static ReleaseInfo Latest(TimeSpan timeout) {
            using (var cancel = new CancellationTokenSource(timeout)) {
                var request = new HttpRequestMessage(HttpMethod.Get, Api);
                request.Headers.Accept.ParseAdd("application/vnd.github+json");
                using (var response = Http.SendAsync(request, cancel.Token).GetAwaiter().GetResult()) {
                    if (!response.IsSuccessStatusCode)
                        throw new InvalidOperationException("GitHub answered " + (int)response.StatusCode + " " + response.ReasonPhrase + ".");
                    string json = response.Content.ReadAsStringAsync().GetAwaiter().GetResult();
                    return ParseGitHub(json) ?? throw new InvalidDataException("GitHub's latest release has no FULL ZIP with a published SHA-256.");
                }
            }
        }

        /// GitHub's release JSON: the FULL ZIP, its .sha256 file and GitHub's digest for it, all
        /// on this repository's download path; null when any is missing.
        internal static ReleaseInfo ParseGitHub(string json) {
            var root = Parse(json) as IDictionary<string, object>;
            if (root == null || Bool(root, "draft")) return null;
            string tag = Str(root, "tag_name");
            if (string.IsNullOrWhiteSpace(tag) || !(Get(root, "assets") is IEnumerable assets)) return null;
            var release = new ReleaseInfo { Version = tag.Trim(), Notes = Str(root, "body") ?? "", Origin = "GitHub (" + Repository + ")" };
            foreach (var a in assets.OfType<IDictionary<string, object>>()) {
                string name = Str(a, "name") ?? "", url = Str(a, "browser_download_url") ?? "";
                if (name.EndsWith("-FULL.zip", StringComparison.OrdinalIgnoreCase)) {
                    release.ZipName = name; release.Urls.Add(url);
                    release.Size = Long(a, "size");
                    string digest = Str(a, "digest") ?? "";
                    if (digest.StartsWith("sha256:", StringComparison.OrdinalIgnoreCase)) release.Sha256 = digest.Substring(7).ToLowerInvariant();
                } else if (name.EndsWith("-FULL.zip.sha256", StringComparison.OrdinalIgnoreCase)) release.ShaUrl = url;
            }
            if (release.Urls.Count != 1 || !OnGitHub(release.Urls[0]) || !OnGitHub(release.ShaUrl) || !ValidSha256(release.Sha256) || !SafeName(release.ZipName))
                return null;
            return release;
        }

        static bool OnGitHub(string url) { return url != null && url.StartsWith(Downloads, StringComparison.OrdinalIgnoreCase); }

        /// A signed release file (format 1, above), checked against `trusted` (Setup's own keys
        /// when null). Throws with what is wrong, for the player.
        internal static ReleaseInfo ParseReleaseFile(string json, string origin, IList<ReleaseKey> trusted = null) {
            var outer = Parse(json) as IDictionary<string, object>;
            if (outer == null) throw new InvalidDataException("This is not a Liveleek release file (not a JSON object).");
            long format = Long(outer, "format");
            if (format != ReleaseFileFormat)
                throw new InvalidDataException(format > ReleaseFileFormat
                    ? "This release file is format " + format + "; this Setup reads format " + ReleaseFileFormat + ". Get the newer Install Liveleek.exe."
                    : "This is not a Liveleek release file (no \"format\": 1).");
            string text = Str(outer, "release");
            if (string.IsNullOrEmpty(text) || text.Length > ReleaseFileMost) throw new InvalidDataException("This release file has no signed release in it.");
            // The signature first: nothing in an unsigned or wrongly signed file is believed.
            var signer = ReleaseKey.Check(text, Str(outer, "key"), Str(outer, "signature"), trusted ?? ReleaseKey.Trusted);
            var root = Parse(text) as IDictionary<string, object>;
            if (root == null) throw new InvalidDataException("The signed release is not a JSON object.");
            if (Str(root, "product") != "Liveleek") throw new InvalidDataException("This release file is not for Liveleek.");
            string version = Str(root, "version");
            if (string.IsNullOrWhiteSpace(version) || SetupForm.Numbers(version).Length == 0)
                throw new InvalidDataException("The release file has no version number.");
            var full = Get(root, "full") as IDictionary<string, object>;
            if (full == null) throw new InvalidDataException("The release file has no \"full\" ZIP.");
            var release = new ReleaseInfo {
                Version = version.Trim(), Notes = Str(root, "notes") ?? "", ZipName = Str(full, "name"),
                Sha256 = (Str(full, "sha256") ?? "").Trim().ToLowerInvariant(), Size = Long(full, "size"),
                Origin = origin, FromFile = true, Signer = signer.Name, Published = Str(root, "published") ?? "",
            };
            if (!SafeName(release.ZipName) || !release.ZipName.EndsWith(".zip", StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException("The release file's ZIP name is not a plain .zip file name.");
            if (!ValidSha256(release.Sha256)) throw new InvalidDataException("The release file's sha256 is not 64 hex digits.");
            if (release.Size <= 0) throw new InvalidDataException("The release file has no ZIP size.");
            if (Get(full, "urls") is IEnumerable urls && !(Get(full, "urls") is string))
                foreach (var u in urls) {
                    string url = (u as string ?? "").Trim();
                    if (!Uri.TryCreate(url, UriKind.Absolute, out var parsed) || parsed.Scheme != Uri.UriSchemeHttps)
                        throw new InvalidDataException("Every download URL must start with https:// (" + (url.Length > 80 ? url.Substring(0, 80) + "…" : url) + ").");
                    release.Urls.Add(parsed.AbsoluteUri);
                }
            if (release.Urls.Count == 0) throw new InvalidDataException("The release file lists no download URLs.");
            return release;
        }

        /// Reads a release file from disk (at most 1 MB).
        internal static ReleaseInfo ReadReleaseFile(string path) {
            var info = new FileInfo(path);
            if (!info.Exists) throw new FileNotFoundException("No file at " + path);
            if (info.Length > ReleaseFileMost) throw new InvalidDataException("That file is too big to be a Liveleek release file.");
            return ParseReleaseFile(File.ReadAllText(path), info.Name);
        }

        /// Signs `releaseJson` (the inner release, checked first with the same rules Setup uses)
        /// with a private key file and returns the release file's text.
        internal static string SignReleaseFile(string privateKeyText, string releaseJson) {
            var key = ReleaseKey.ReadPrivate(privateKeyText, out var ecdsa);
            using (ecdsa) {
                string text = releaseJson.Trim();
                string signature = Convert.ToBase64String(ecdsa.SignData(System.Text.Encoding.UTF8.GetBytes(text), System.Security.Cryptography.HashAlgorithmName.SHA256));
                var serializer = new JavaScriptSerializer();
                string file = "{\r\n  \"format\": " + ReleaseFileFormat + ",\r\n  \"key\": " + serializer.Serialize(key.Id) +
                    ",\r\n  \"release\": " + serializer.Serialize(text) + ",\r\n  \"signature\": " + serializer.Serialize(signature) + "\r\n}\r\n";
                // Read back with the signing key alone: the file must pass Setup's own checks.
                ParseReleaseFile(file, "check", new[] { key });
                return file;
            }
        }

        static bool SafeName(string name) {
            return !string.IsNullOrWhiteSpace(name) && name.IndexOfAny(Path.GetInvalidFileNameChars()) < 0 && name != "." && name != "..";
        }

        // ---------------------------------------------------------------- fetching it

        /// Downloads the release's FULL ZIP into `temp`, checks it, and unpacks its Liveleek\
        /// folder: the payload Setup then installs as it does one beside it.
        internal static Payload Fetch(ReleaseInfo release, string temp, Action<double, string> progress, CancellationToken cancel) {
            Directory.CreateDirectory(temp);
            string zip = Path.Combine(temp, release.ZipName);
            if (release.ShaUrl != null) {
                progress(0, "Checking the release's published SHA-256…");
                string published;
                using (var sha = Http.GetAsync(release.ShaUrl, cancel).GetAwaiter().GetResult()) {
                    sha.EnsureSuccessStatusCode();
                    published = ShaFile(sha.Content.ReadAsStringAsync().GetAwaiter().GetResult());
                }
                if (!string.Equals(published, release.Sha256, StringComparison.OrdinalIgnoreCase))
                    throw new InvalidDataException("The release's checksum file does not match GitHub's digest for the ZIP. Nothing was installed.");
            }
            var failures = new List<string>();
            bool fetched = false;
            foreach (string url in release.Urls) {
                cancel.ThrowIfCancellationRequested();
                string host = new Uri(url).Host;
                try {
                    Download(url, zip, release.Size, (f, mb) => progress(f * 0.85, "Downloading Liveleek " + release.Version + " from " + host + "… " + mb), cancel);
                    progress(0.86, "Checking the download…");
                    Verify(zip, release);
                    fetched = true;
                    break;
                } catch (OperationCanceledException) { throw; }
                catch (Exception e) {
                    failures.Add(host + ": " + e.GetBaseException().Message);
                    try { File.Delete(zip); } catch (Exception) { }
                }
            }
            if (!fetched) throw new InvalidOperationException("Liveleek " + release.Version + " could not be downloaded:\n" + string.Join("\n", failures));
            progress(0.9, "Unpacking Liveleek " + release.Version + "…");
            string unpacked = Path.Combine(temp, "package");
            Unpack(zip, unpacked, cancel);
            try { File.Delete(zip); } catch (Exception) { }
            var payload = Engine.FindPayload(unpacked);
            if (payload == null) throw new InvalidDataException("The release ZIP has no Liveleek folder with Liveleek.exe and bin\\larp.exe in it.");
            progress(1, "Liveleek " + release.Version + " downloaded and checked.");
            return payload;
        }

        /// The downloaded ZIP's size and SHA-256 against the release's.
        internal static void Verify(string zip, ReleaseInfo release) {
            long length = new FileInfo(zip).Length;
            if (release.Size > 0 && length != release.Size)
                throw new InvalidDataException("the download is " + length + " bytes, not the release's " + release.Size + ".");
            if (!string.Equals(Engine.Sha256(zip), release.Sha256, StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException("the download does not match the release's SHA-256.");
        }

        /// The ZIP's Liveleek\ folder into `folder` (nothing else: an older FULL ZIP also holds
        /// Setup and the release notes). Every entry must stay inside `folder`.
        internal static void Unpack(string zip, string folder, CancellationToken cancel) {
            string root = Path.GetFullPath(folder).TrimEnd('\\') + "\\";
            using (var archive = ZipFile.OpenRead(zip)) {
                foreach (var entry in archive.Entries) {
                    cancel.ThrowIfCancellationRequested();
                    string name = entry.FullName.Replace('\\', '/');
                    if (!name.StartsWith("Liveleek/", StringComparison.Ordinal)) continue;
                    string dest = Path.GetFullPath(Path.Combine(root, name.Replace('/', '\\')));
                    if (!dest.StartsWith(root, StringComparison.OrdinalIgnoreCase))
                        throw new InvalidDataException("The release ZIP has an entry outside its folder: " + entry.FullName);
                    if (name.EndsWith("/", StringComparison.Ordinal)) { Directory.CreateDirectory(dest); continue; }
                    Directory.CreateDirectory(Path.GetDirectoryName(dest));
                    entry.ExtractToFile(dest, true);
                }
            }
        }

        /// The first 64-hex word of a .sha256 file ("<hash>  <name>").
        internal static string ShaFile(string text) {
            foreach (string word in (text ?? "").Split(new[] { ' ', '\t', '\r', '\n', '*' }, StringSplitOptions.RemoveEmptyEntries))
                if (ValidSha256(word)) return word.ToLowerInvariant();
            return null;
        }

        static void Download(string url, string file, long expected, Action<double, string> progress, CancellationToken cancel) {
            using (var response = Http.GetAsync(url, HttpCompletionOption.ResponseHeadersRead, cancel).GetAwaiter().GetResult()) {
                response.EnsureSuccessStatusCode();
                long total = response.Content.Headers.ContentLength ?? expected;
                if (expected > 0 && total > expected * 2) throw new InvalidDataException("the server offers a far bigger file than the release's.");
                using (var input = response.Content.ReadAsStreamAsync().GetAwaiter().GetResult())
                using (var output = File.Create(file)) {
                    var buffer = new byte[1 << 16]; long done = 0; int n;
                    while ((n = input.ReadAsync(buffer, 0, buffer.Length, cancel).GetAwaiter().GetResult()) > 0) {
                        output.Write(buffer, 0, n);
                        done += n;
                        if (expected > 0 && done > expected) throw new InvalidDataException("the download is bigger than the release's ZIP.");
                        progress(total > 0 ? Math.Min(1, (double)done / total) : 0, (done >> 20) + " of " + Math.Max(1, total >> 20) + " MB");
                    }
                }
            }
        }

        // ---------------------------------------------------------------- JSON

        static object Parse(string json) {
            try { return new JavaScriptSerializer { MaxJsonLength = (int)ReleaseFileMost * 8 }.DeserializeObject(json ?? ""); }
            catch (ArgumentException) { return null; }
            catch (InvalidOperationException) { return null; }
        }
        static object Get(IDictionary<string, object> o, string key) {
            foreach (var pair in o) if (string.Equals(pair.Key, key, StringComparison.OrdinalIgnoreCase)) return pair.Value;
            return null;
        }
        static string Str(IDictionary<string, object> o, string key) { return Get(o, key) as string; }
        static bool Bool(IDictionary<string, object> o, string key) { return Get(o, key) is bool b && b; }
        static long Long(IDictionary<string, object> o, string key) {
            switch (Get(o, key)) {
                case int i: return i;
                case long l: return l;
                case decimal d when d == Math.Floor(d) && d >= 0 && d <= long.MaxValue: return (long)d;
                default: return 0;
            }
        }
    }
}
