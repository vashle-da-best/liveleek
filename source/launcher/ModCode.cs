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
        internal List<SharedMod> Mods=new List<SharedMod>();
    }
    internal sealed class SharedMod { internal string Id, Version; internal bool Enabled; internal List<ModAsset> Assets=new List<ModAsset>(); }

    /// Share codes. A code holds everything itself (no server): the profile's name, and each mod's
    /// id, version and file hashes; nothing about the player, the PC or their settings. Whoever
    /// uses it gets the very same files or none, and can update each mod afterwards.
    internal static class ModCode {
        const string Start="LIVELEEK1-", Bad="This is not a complete Liveleek mod code. Copy it again, all of it.";

        internal static string Write(SharedProfile p) {
            var text=new StringBuilder(); text.Append(ModStore.CleanName(p.Name)).Append('\n');
            foreach(var mod in p.Mods) {
                text.Append(mod.Id).Append('\t').Append(mod.Version).Append('\t').Append(mod.Enabled?'1':'0');
                foreach(var asset in mod.Assets) text.Append('\t').Append(asset.Name).Append('\t').Append(asset.Sha256);
                text.Append('\n');
            }
            byte[] plain=Install.Utf8.GetBytes(text.ToString());
            using(var output=new MemoryStream()) {
                using(var packed=new BrotliStream(output,CompressionLevel.SmallestSize,true)) packed.Write(plain,0,plain.Length);
                byte[] body=output.ToArray();
                return Start+Convert.ToBase64String(SHA256.HashData(body).Take(3).Concat(body).ToArray()).TrimEnd('=').Replace('+','-').Replace('/','_');
            }
        }

        internal static SharedProfile Read(string code) {
            string text=Regex.Replace(code??"",@"\s+","");
            bool ours=text.StartsWith(Start,StringComparison.OrdinalIgnoreCase);
            if(!ours && Regex.IsMatch(text,@"^LIVELEEK\d+-",RegexOptions.IgnoreCase)) throw new InvalidDataException("This code was made by a newer Liveleek. Update Liveleek to use it.");
            if(!ours || text.Length>200000) throw new InvalidDataException(Bad);
            text=text.Substring(Start.Length).Replace('-','+').Replace('_','/'); text+=new string('=',(4-text.Length%4)%4);
            string plain;
            try {
                byte[] all=Convert.FromBase64String(text);
                if(all.Length<5 || !SHA256.HashData(all.AsSpan(3)).AsSpan(0,3).SequenceEqual(all.AsSpan(0,3))) throw new InvalidDataException(Bad);
                using(var packed=new BrotliStream(new MemoryStream(all,3,all.Length-3),CompressionMode.Decompress))
                using(var output=new MemoryStream()) {
                    var buffer=new byte[1<<14]; int n;
                    while((n=packed.Read(buffer,0,buffer.Length))>0) { if(output.Length+n>4<<20) throw new InvalidDataException(Bad); output.Write(buffer,0,n); }
                    plain=Install.Utf8.GetString(output.ToArray());
                }
            } catch(Exception e) when(e is FormatException || e is InvalidOperationException) { throw new InvalidDataException(Bad); }
            string[] lines=plain.Split('\n'); var shared=new SharedProfile { Name=ModStore.CleanName(lines[0]) }; var seen=new HashSet<string>(StringComparer.Ordinal);
            foreach(string line in lines.Skip(1).Where(x=>x.Length>0)) {
                string[] parts=line.Split('\t');
                if(parts.Length<5 || parts.Length%2==0 || !ModCatalog.SafeId(parts[0]) || !seen.Add(parts[0]) || !SafeVersion(parts[1]) || shared.Mods.Count>=500) throw new InvalidDataException(Bad);
                var mod=new SharedMod { Id=parts[0], Version=parts[1], Enabled=parts[2]=="1" };
                for(int i=3;i<parts.Length;i+=2) {
                    if(!ModPaths.Safe(parts[i]) || parts[i].Contains('/') || !PackageUpdate.ValidChecksum(parts[i+1])) throw new InvalidDataException(Bad);
                    mod.Assets.Add(new ModAsset { Name=parts[i], Sha256=parts[i+1].ToLowerInvariant() });
                }
                shared.Mods.Add(mod);
            }
            return shared;
        }
        static bool SafeVersion(string v) { return v.Length>0 && v.Length<=200 && !Regex.IsMatch(v,@"[\p{C}\\]|\.\."); }
    }
}
