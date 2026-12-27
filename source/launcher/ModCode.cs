using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using System.Text.RegularExpressions;

namespace Liveleek {
    /// A share code's content: a profile's name and the exact version of each mod.
    internal sealed class SharedProfile {
        internal string Name;
        /// The mode for VISE beside a mod with its own ViceHook; null for the usual one.
        internal string ViseCoexist;
        internal List<SharedMod> Mods=new List<SharedMod>();
    }
    internal sealed class SharedMod {
        internal string Id, Version; internal bool Enabled; internal List<ModAsset> Assets=new List<ModAsset>();
        /// The player's own "Install as"; null for Auto.
        internal string Kind;
        /// Only there because another mod needs it.
        internal bool Auto;
        /// What its page asks for and the player does without.
        internal List<string> NotNeeded=new List<string>();
    }

    /// Share codes. A code holds everything itself (no server): the profile's name, and each mod's
    /// id, version and file hashes; nothing about the player, the PC or their settings. Whoever
    /// uses it gets the very same files or none, and can update each mod afterwards.
    ///
    /// LIVELEEK1- lists the mods. LIVELEEK2- also has the install types, mods that only came for others,
    /// needs left out and the VISE mode; it is written only when there is one of these, for a launcher
    /// before 1.3.63 cannot read it. Neither says when a program starts: that is for whoever uses it.
    internal static class ModCode {
        internal const string Extension=".liveleek-mods";
        const int Longest=200000;
        /// Enough for the longest code broken into lines of 76.
        const long MostTried=300000000;
        const string Bad="This is not a complete Liveleek mod code. Copy it again, all of it.";

        static bool More(SharedMod x) { return x.Auto || x.NotNeeded.Count>0 || Own(x.Kind)!=null; }
        static string Own(string kind) { return String.IsNullOrEmpty(kind) || kind==ModInstallKind.Auto ? null : kind; }
        internal static string Write(SharedProfile p) {
            bool more=p.ViseCoexist=="standalone" || p.Mods.Any(More);
            var text=new StringBuilder(); var hashes=new List<byte>(); text.Append(ModStore.CleanName(p.Name)).Append('\n');
            if(more) text.Append(p.ViseCoexist=="standalone" ? "standalone" : "").Append('\n');
            foreach(var mod in p.Mods) {
                text.Append(mod.Id).Append('\t').Append(mod.Version).Append('\t').Append((mod.Enabled?1:0)+(mod.Auto?2:0));
                if(more) text.Append('\t').Append(Own(mod.Kind)).Append('\t').Append(String.Join(" ",mod.NotNeeded.Distinct()));
                foreach(var asset in mod.Assets) {
                    text.Append('\t').Append(asset.Name);
                    // As bytes, all at the end: in hex they are the largest part of a code, and nothing shortens them.
                    if(more) hashes.AddRange(Convert.FromHexString(asset.Sha256)); else text.Append('\t').Append(asset.Sha256);
                }
                text.Append('\n');
            }
            byte[] plain=Install.Utf8.GetBytes(text.ToString()); if(more) plain=plain.Append((byte)0).Concat(hashes).ToArray();
            using(var output=new MemoryStream()) {
                using(var packed=new BrotliStream(output,CompressionLevel.SmallestSize,true)) packed.Write(plain,0,plain.Length);
                byte[] body=output.ToArray();
                return (more ? "LIVELEEK2-" : "LIVELEEK1-")+Convert.ToBase64String(SHA256.HashData(body).Take(3).Concat(body).ToArray()).TrimEnd('=').Replace('+','-').Replace('/','_');
            }
        }

        /// A code saved as a file: the code's text and nothing else.
        internal static string ReadFile(string file) {
            if(new FileInfo(file).Length>Longest+100) throw new InvalidDataException("This is not a file of Liveleek mods.");
            return File.ReadAllText(file);
        }
        /// The code in `text`, which may be a whole message around it, broken into lines or not.
        internal static SharedProfile Read(string text) {
            text??=""; bool newer=false; int pieces=0; long tried=0;
            var starts=text.Length>1<<20 ? new List<Match>() : Regex.Matches(text,@"(?<![A-Za-z0-9])LIVELEEK(\d{1,4})-",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant).ToList();
            for(int i=0;i<starts.Count;i++) {
                string kind=starts[i].Groups[1].Value; if(kind!="1" && kind!="2") { newer=true; continue; }
                int from=starts[i].Index+starts[i].Length, to=i+1<starts.Count ? starts[i+1].Index : text.Length;
                // Words after the code look like more of it: it ends where its check sum fits.
                var code=new StringBuilder();
                foreach(Match piece in Regex.Matches(text.Substring(from,to-from),@"\G\s*([A-Za-z0-9_-]+)",RegexOptions.CultureInvariant)) {
                    code.Append(piece.Groups[1].Value); if(code.Length>Longest) break;
                    // For the whole text, not for each start: a text made for it would hold the window for hours.
                    if(++pieces>4000 || (tried+=code.Length)>MostTried) throw new InvalidDataException(Bad);
                    byte[] body=Whole(code.ToString()); if(body!=null) return Unpack(body,kind=="2");
                }
            }
            throw new InvalidDataException(newer ? "This code was made by a newer Liveleek. Update Liveleek to use it." : Bad);
        }
        /// The packed content of a complete code, else null.
        static byte[] Whole(string code) {
            if(code.Length%4==1) return null;
            byte[] all; try { all=Convert.FromBase64String(code.Replace('-','+').Replace('_','/')+new string('=',(4-code.Length%4)%4)); } catch(FormatException) { return null; }
            return all.Length<5 || !SHA256.HashData(all.AsSpan(3)).AsSpan(0,3).SequenceEqual(all.AsSpan(0,3)) ? null : all.AsSpan(3).ToArray();
        }
        static SharedProfile Unpack(byte[] body,bool more) {
            byte[] all;
            try {
                using(var packed=new BrotliStream(new MemoryStream(body),CompressionMode.Decompress))
                using(var output=new MemoryStream()) {
                    var buffer=new byte[1<<14]; int n;
                    while((n=packed.Read(buffer,0,buffer.Length))>0) { if(output.Length+n>4<<20) throw new InvalidDataException(Bad); output.Write(buffer,0,n); }
                    all=output.ToArray();
                }
            } catch(InvalidOperationException) { throw new InvalidDataException(Bad); }
            int end=more ? Array.IndexOf(all,(byte)0) : all.Length; if(end<0) throw new InvalidDataException(Bad);
            string[] lines=Install.Utf8.GetString(all,0,end).Split('\n'); int at=end+1, first=more ? 5 : 3, step=more ? 1 : 2;
            var shared=new SharedProfile { Name=ModStore.CleanName(lines[0]) }; var seen=new HashSet<string>(StringComparer.Ordinal);
            if(more) { if(lines.Length<2 || lines[1]!="" && lines[1]!="standalone") throw new InvalidDataException(Bad); if(lines[1]!="") shared.ViseCoexist=lines[1]; }
            foreach(string line in lines.Skip(more ? 2 : 1).Where(x=>x.Length>0)) {
                string[] parts=line.Split('\t');
                if(parts.Length<first+step || (parts.Length-first)%step!=0 || !ModCatalog.SafeId(parts[0]) || !seen.Add(parts[0]) || !SafeVersion(parts[1]) || shared.Mods.Count>=500) throw new InvalidDataException(Bad);
                var mod=new SharedMod { Id=parts[0], Version=parts[1], Enabled=parts[2]=="1" || more && parts[2]=="3", Auto=more && (parts[2]=="2" || parts[2]=="3") };
                if(more) {
                    if(!ModInstallKind.ValidOverride(parts[3])) throw new InvalidDataException(Bad);
                    mod.Kind=Own(parts[3]); mod.NotNeeded=parts[4].Split(' ',StringSplitOptions.RemoveEmptyEntries).ToList();
                    if(mod.NotNeeded.Count>50 || !mod.NotNeeded.All(ModCatalog.SafeId)) throw new InvalidDataException(Bad);
                }
                for(int i=first;i<parts.Length;i+=step) {
                    string sha; if(!more) sha=parts[i+1]; else { if(all.Length-at<32) throw new InvalidDataException(Bad); sha=Convert.ToHexString(all,at,32); at+=32; }
                    if(!ModPaths.Safe(parts[i]) || parts[i].Contains('/') || !PackageUpdate.ValidChecksum(sha)) throw new InvalidDataException(Bad);
                    mod.Assets.Add(new ModAsset { Name=parts[i], Sha256=sha.ToLowerInvariant() });
                }
                shared.Mods.Add(mod);
            }
            if(more && at!=all.Length) throw new InvalidDataException(Bad);
            return shared;
        }
        static bool SafeVersion(string v) { return v.Length>0 && v.Length<=200 && !Regex.IsMatch(v,@"[\p{C}\\]|\.\."); }
    }
}
