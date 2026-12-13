using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;

namespace LiveleekSetup {
    /// A key that signs release files: ECDSA on P-256 with SHA-256 (.NET Framework 4.7+ has it
    /// built in, so Setup needs no library). Setup trusts the public keys in release-keys.txt,
    /// which is built into the exe; the private key stays with the developer, off this repo.
    ///
    /// Public key line (release-keys.txt):  P-256 <base64 of X||Y, 64 bytes> <name…>
    /// Private key file (never published):  liveleek-release-key 1 / name / x / y / d lines.
    /// A key's id is the first 8 bytes of the SHA-256 of X||Y, in hex: release files name it so
    /// Setup knows which trusted key to check against (several can be trusted at once while one
    /// replaces another).
    internal sealed class ReleaseKey {
        public string Name, Id;
        public byte[] X, Y;

        const string PrivateHeader = "liveleek-release-key 1";

        /// The keys this Setup trusts (release-keys.txt, built in). Empty: no release file is accepted.
        internal static IList<ReleaseKey> Trusted => trusted ?? (trusted = LoadTrusted());
        static IList<ReleaseKey> trusted;

        static IList<ReleaseKey> LoadTrusted() {
            using (var stream = typeof(ReleaseKey).Assembly.GetManifestResourceStream("LiveleekSetup.release-keys.txt")) {
                if (stream == null) return new ReleaseKey[0];
                using (var reader = new StreamReader(stream)) return ParseTrusted(reader.ReadToEnd());
            }
        }

        /// release-keys.txt: one "P-256 <base64> <name>" per line; blank lines and # comments skipped.
        internal static IList<ReleaseKey> ParseTrusted(string text) {
            var keys = new List<ReleaseKey>();
            int number = 0;
            foreach (string raw in (text ?? "").Split('\n')) {
                number++;
                string line = raw.Trim();
                if (line.Length == 0 || line.StartsWith("#", StringComparison.Ordinal)) continue;
                string[] parts = line.Split(new[] { ' ', '\t' }, 3, StringSplitOptions.RemoveEmptyEntries);
                byte[] q = null;
                try { if (parts.Length >= 2) q = Convert.FromBase64String(parts[1]); } catch (FormatException) { }
                if (parts.Length < 2 || parts[0] != "P-256" || q == null || q.Length != 64)
                    throw new InvalidDataException("release-keys.txt line " + number + " is not \"P-256 <base64 public key> <name>\".");
                keys.Add(Make(q.Take(32).ToArray(), q.Skip(32).ToArray(), parts.Length > 2 ? parts[2].Trim() : "key " + number));
            }
            return keys;
        }

        static ReleaseKey Make(byte[] x, byte[] y, string name) {
            using (var sha = SHA256.Create()) {
                byte[] hash = sha.ComputeHash(x.Concat(y).ToArray());
                return new ReleaseKey { X = x, Y = y, Name = name, Id = BitConverter.ToString(hash, 0, 8).Replace("-", "").ToLowerInvariant() };
            }
        }

        /// The release-keys.txt line for this key.
        internal string PublicLine => "P-256 " + Convert.ToBase64String(X.Concat(Y).ToArray()) + " " + Name;

        /// Checks `signed` (the release text's exact UTF-8 bytes) against the trusted key `id`
        /// names. Returns that key, or throws saying why the file cannot be trusted.
        internal static ReleaseKey Check(string signed, string id, string signatureBase64, IList<ReleaseKey> keys) {
            if (keys == null || keys.Count == 0)
                throw new InvalidDataException("This Setup trusts no release-file signing keys, so it cannot use release files.");
            if (string.IsNullOrWhiteSpace(id) || string.IsNullOrWhiteSpace(signatureBase64))
                throw new InvalidDataException("This release file is not signed. Setup only uses release files signed by the Liveleek developer.");
            var key = keys.FirstOrDefault(k => string.Equals(k.Id, id.Trim(), StringComparison.OrdinalIgnoreCase));
            if (key == null)
                throw new InvalidDataException("This release file is signed with a key this Setup does not trust (" + id.Trim() + "). It may be fake, or from a fork of Liveleek.");
            byte[] signature;
            try { signature = Convert.FromBase64String(signatureBase64.Trim()); } catch (FormatException) { signature = null; }
            bool good = false;
            if (signature != null && signature.Length == 64)
                using (var ecdsa = ECDsa.Create(new ECParameters { Curve = ECCurve.NamedCurves.nistP256, Q = new ECPoint { X = key.X, Y = key.Y } }))
                    good = ecdsa.VerifyData(Encoding.UTF8.GetBytes(signed), signature, HashAlgorithmName.SHA256);
            if (!good) throw new InvalidDataException("This release file's signature does not match: it was changed after it was signed, or it is fake. Do not use it.");
            return key;
        }

        // ---------------------------------------------------------------- the developer's side

        /// A new key pair: the private key file's text, and the key (for its public line).
        internal static string NewPrivate(string name, out ReleaseKey key) {
            if (string.IsNullOrWhiteSpace(name) || name.IndexOfAny(new[] { '\r', '\n' }) >= 0) throw new ArgumentException("Give the key a one-line name.");
            using (var ecdsa = ECDsa.Create(ECCurve.NamedCurves.nistP256)) {
                var p = ecdsa.ExportParameters(true);
                key = Make(p.Q.X, p.Q.Y, name.Trim());
                return PrivateHeader + "\r\n" +
                    "# PRIVATE. Anyone with this file can sign Liveleek releases that Setup trusts.\r\n" +
                    "# Keep it off GitHub and off this PC's synced folders; keep an offline backup.\r\n" +
                    "name " + key.Name + "\r\n" +
                    "id " + key.Id + "\r\n" +
                    "x " + Convert.ToBase64String(p.Q.X) + "\r\n" +
                    "y " + Convert.ToBase64String(p.Q.Y) + "\r\n" +
                    "d " + Convert.ToBase64String(p.D) + "\r\n";
            }
        }

        /// Reads a private key file; `ecdsa` signs with it (dispose it).
        internal static ReleaseKey ReadPrivate(string text, out ECDsa ecdsa) {
            var lines = (text ?? "").Split('\n').Select(l => l.Trim()).Where(l => l.Length > 0 && !l.StartsWith("#", StringComparison.Ordinal)).ToList();
            if (lines.Count == 0 || lines[0] != PrivateHeader) throw new InvalidDataException("That is not a Liveleek release private key file.");
            var fields = lines.Skip(1).Select(l => l.Split(new[] { ' ' }, 2)).Where(f => f.Length == 2).ToDictionary(f => f[0], f => f[1].Trim());
            byte[] Field(string n) {
                try { if (fields.TryGetValue(n, out var v)) { var b = Convert.FromBase64String(v); if (b.Length == 32) return b; } } catch (FormatException) { }
                throw new InvalidDataException("The private key file's \"" + n + "\" line is missing or damaged.");
            }
            byte[] x = Field("x"), y = Field("y"), d = Field("d");
            var key = Make(x, y, fields.TryGetValue("name", out var name) ? name : "unnamed key");
            ecdsa = ECDsa.Create(new ECParameters { Curve = ECCurve.NamedCurves.nistP256, Q = new ECPoint { X = x, Y = y }, D = d });
            // The d must belong to x and y: sign and check once.
            byte[] probe = Encoding.UTF8.GetBytes("liveleek key check");
            using (var pub = ECDsa.Create(new ECParameters { Curve = ECCurve.NamedCurves.nistP256, Q = new ECPoint { X = x, Y = y } }))
                if (!pub.VerifyData(probe, ecdsa.SignData(probe, HashAlgorithmName.SHA256), HashAlgorithmName.SHA256)) {
                    ecdsa.Dispose(); ecdsa = null;
                    throw new InvalidDataException("The private key file's d does not match its x and y.");
                }
            return key;
        }
    }
}
