using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;

namespace Liveleek {
    /// A file the launcher put in a profile's folder.
    public sealed class PlacedFile {
        public string Mod { get; set; }
        public string Version { get; set; }
        public long Size { get; set; }
        public long Time { get; set; }
        public bool Copy { get; set; }
    }

    /// Building a profile's live\ folder from the library.
    internal sealed partial class ModStore {
        /// Read-only kinds: hard-linked from the library, so another profile with the mod costs no
        /// space and no copying. Every other kind is copied: a mod may write to it.
        static readonly HashSet<string> Linked=new HashSet<string>(StringComparer.OrdinalIgnoreCase) {
            ".dll",".asi",".exe",".addon64",".node",".pak",".rpf",".so",".wav",".ogg",".mp3",".flac",".m4a",".opus",".xma",".wem",".bnk",
            ".png",".jpg",".jpeg",".webp",".gif",".bmp",".dds",".tga",".ico",".svg",".ttf",".otf",".woff",".woff2",".fnt",
            ".fx",".fxh",".hlsl",".dxil",".cso",".glb",".gltf",".obj",".fbx",".ydr",".ydd",".ytd",".yft",".mp4",".webm",".onnx" };
        [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern bool CreateHardLinkW(string link,string existing,IntPtr security);

        static string At(string profileFolder,string live,string place) {
            // Companion apps & installers live in <profile>\tools\ so larp's LARP_MOD_PROFILE (live\) stays pure game files.
            string root=place.StartsWith("tools/",StringComparison.OrdinalIgnoreCase) ? profileFolder : live;
            return Path.Combine(root,place.Replace('/','\\'));
        }
        static string At(string live,string place) { return At(Path.GetDirectoryName(live),live,place); }
        string PlacedList(string id) { return Path.Combine(ProfileFolder(id),"placed.json"); }
        string Stash(string id,string mod,string place) { return Path.Combine(ProfileFolder(id),"stash",mod,place.Replace('/','\\')); }
        Dictionary<string,PlacedFile> Placed(string id) {
            var none=new Dictionary<string,PlacedFile>(StringComparer.OrdinalIgnoreCase);
            if(!File.Exists(PlacedList(id))) return none;
            try {
                var list=new JsonCodec().Deserialize<Dictionary<string,PlacedFile>>(File.ReadAllText(PlacedList(id)));
                if(list!=null) foreach(var pair in list) if(pair.Value!=null && ModPaths.Safe(pair.Key) && ModCatalog.SafeId(pair.Value.Mod)) none[pair.Key]=pair.Value;
            } catch(Exception e) when(ModCatalog.Ordinary(e)) { }
            return none;
        }
        /// Whether the file is there and is no longer what was placed: the player or a mod wrote to it.
        static bool Changed(string file,PlacedFile placed) {
            var info=new FileInfo(file); return info.Exists && (info.Length!=placed.Size || info.LastWriteTimeUtc.Ticks!=placed.Time);
        }
        static void MoveTo(string from,string to) { Directory.CreateDirectory(Path.GetDirectoryName(to)); Writable(to); File.Move(from,to,true); }
        static void CopyTo(string from,string to) { Directory.CreateDirectory(Path.GetDirectoryName(to)); Writable(to); File.Copy(from,to,true); }
        /// Takes the read-only mark off a file that is about to be replaced or removed. Some players
        /// set it on a settings file, and every start would fail at the next update of that mod.
        static void Writable(string file) {
            if(File.Exists(file) && (File.GetAttributes(file) & FileAttributes.ReadOnly)!=0) File.SetAttributes(file,File.GetAttributes(file) & ~FileAttributes.ReadOnly);
        }
        static void Delete(string file) { Writable(file); File.Delete(file); }

        /// Makes the profile's folder match its mods and returns the plan. Files a mod or the player
        /// made there stay. Settings that were changed stay too, over an update as well, and wait in
        /// stash\ while their mod is off. Not while the game runs: it has the files open.
        internal Plan Sync(ModProfile p) {
            lock(gate) {
                var plan=Make(p); string prof=ProfileFolder(p.Id), live=Live(p.Id); var placed=Placed(p.Id);
                Directory.CreateDirectory(live);
                var next=new Dictionary<string,PlacedFile>(StringComparer.OrdinalIgnoreCase);
                try {
                    foreach(var pair in placed) {
                        if(plan.Files.TryGetValue(pair.Key,out var want) && want.Mod.Id==pair.Value.Mod) continue;
                        string file=At(prof,live,pair.Key);
                        if(pair.Value.Copy && Changed(file,pair.Value)) MoveTo(file,Stash(p.Id,pair.Value.Mod,pair.Key));
                        else if(File.Exists(file)) Delete(file);
                        Prune(pair.Key.StartsWith("tools/",StringComparison.OrdinalIgnoreCase) ? prof : live,Path.GetDirectoryName(file));
                    }
                    foreach(var pair in plan.Files) {
                        var mod=pair.Value.Mod; string file=At(prof,live,pair.Key), from=mod.PathOf(pair.Value.File), kept=Stash(p.Id,mod.Id,pair.Key);
                        placed.TryGetValue(pair.Key,out var old); if(old!=null && old.Mod!=mod.Id) old=null;
                        if(old!=null && File.Exists(file)) {
                            bool changed=Changed(file,old);
                            if(changed && old.Copy || !changed && old.Version==mod.Version) {
                                // After an update, a changed settings file is kept and the new default put beside it.
                                if(old.Version!=mod.Version && !SameFile(file,from)) CopyTo(from,file+".new");
                                next[pair.Key]=new PlacedFile { Mod=mod.Id, Version=mod.Version, Size=old.Size, Time=old.Time, Copy=old.Copy };
                                continue;
                            }
                        }
                        Directory.CreateDirectory(Path.GetDirectoryName(file));
                        bool link=Linked.Contains(Path.GetExtension(pair.Key));
                        // A settings file made there before the mod shipped one is the player's: kept.
                        if(old==null && !link && File.Exists(file)) MoveTo(file,kept);
                        if(File.Exists(file)) Delete(file);
                        // A copy when the disk has no hard links (exFAT).
                        if(!(link && CreateHardLinkW(file,from,IntPtr.Zero))) File.Copy(from,file,true);
                        if(!link) File.SetAttributes(file,FileAttributes.Normal);
                        var info=new FileInfo(file); long time=info.LastWriteTimeUtc.Ticks;
                        next[pair.Key]=new PlacedFile { Mod=mod.Id, Version=mod.Version, Size=info.Length, Time=time, Copy=!link };
                        if(!link && File.Exists(kept)) { File.Move(kept,file,true); if(File.GetLastWriteTimeUtc(file).Ticks==time) File.SetLastWriteTimeUtc(file,DateTime.UtcNow); }
                    }
                } finally {
                    // Also after a failure part way: the next sync starts from what is there.
                    foreach(var pair in placed) if(!next.ContainsKey(pair.Key) && File.Exists(At(prof,live,pair.Key))) next[pair.Key]=pair.Value;
                    Install.Write(PlacedList(p.Id),new JsonCodec().Serialize(next));
                }
                Defaults(live,plan);
                return plan;
            }
        }
        /// ReShade looks for effects where its settings say: beside itself, where they are installed.
        static void Defaults(string live,Plan plan) {
            string settings=Path.Combine(live,"ReShade.ini");
            if(plan.Files.TryGetValue("dxgi.dll",out var proxy) && proxy.Mod.Id==ModLayout.ReShade && !File.Exists(settings))
                Install.Write(settings,"[GENERAL]\r\nEffectSearchPaths=.\\reshade-shaders\\Shaders\\**\r\nTextureSearchPaths=.\\reshade-shaders\\Textures\\**\r\nPresetPath=.\\ReShadePreset.ini\r\n");
        }
        static void Prune(string live,string folder) {
            while(folder.Length>live.Length && Directory.Exists(folder) && !Directory.EnumerateFileSystemEntries(folder).Any()) { Directory.Delete(folder); folder=Path.GetDirectoryName(folder); }
        }
        /// A duplicate starts with the settings changed in the first; the rest is placed by its first sync.
        void CarrySettings(string from,string to) {
            foreach(var pair in Placed(from).Where(x=>x.Value.Copy)) { string file=At(Live(from),pair.Key); if(Changed(file,pair.Value)) CopyTo(file,Stash(to,pair.Value.Mod,pair.Key)); }
            // What waits for a mod that is off waits in the duplicate too.
            var p=Profile(from);
            foreach(var mod in p.Mods) {
                string waits=Path.Combine(ProfileFolder(from),"stash",mod.Id);
                if(Directory.Exists(waits)) foreach(string file in Directory.GetFiles(waits,"*",SearchOption.AllDirectories)) CopyTo(file,Path.Combine(ProfileFolder(to),"stash",mod.Id,Path.GetRelativePath(waits,file)));
            }
            // And the settings files its mods made themselves: most menus and every multiplayer mod
            // keep theirs in one. Nothing places those, so they go where they will be read. For a
            // mod that is off they are looked for where its files would be with every mod on.
            var all=new Lazy<Plan>(()=>Make(new ModProfile { Id=p.Id, Name=p.Name, Mods=p.Mods.Select(x=>new ProfileMod { Id=x.Id, Name=x.Name, Version=x.Version, Enabled=true }).ToList() }));
            foreach(var mod in p.Mods) {
                var places=mod.Enabled ? null : all.Value.Files.Where(x=>x.Value.Mod.Id==mod.Id).Select(x=>x.Key).ToList();
                foreach(var file in Configs(p,mod.Id,places).Where(x=>!x.Shipped)) CopyTo(At(Live(from),file.Place),At(Live(to),file.Place));
            }
        }

        /// What the runtime wrote of its last start with this profile: files that did not load, and
        /// the one that was loading when the game ended.
        internal List<(string File,string Mod,string Problem)> LoadProblems(string id) {
            var found=new List<(string,string,string)>(); string report=Path.Combine(Live(id),"load-report.json");
            if(!File.Exists(report)) return found;
            try {
                var placed=Placed(id);
                using(var doc=System.Text.Json.JsonDocument.Parse(File.ReadAllText(report))) {
                    bool done=doc.RootElement.GetProperty("done").GetBoolean();
                    foreach(var f in doc.RootElement.GetProperty("files").EnumerateArray()) {
                        string file=f.GetProperty("file").GetString()??"", state=f.GetProperty("state").GetString(), mod=placed.TryGetValue(file,out var p) ? p.Mod : "";
                        if(state=="failed") { uint code=f.GetProperty("error").GetUInt32(); found.Add((file,mod,code==126?"a DLL it needs is missing (Windows error 126)":code==193?"it is not a 64-bit Windows DLL":"Windows error "+code)); }
                        else if(state=="loading" && !done) found.Add((file,mod,"the game closed while it was loading"));
                    }
                }
            } catch(Exception e) when(ModCatalog.Ordinary(e)) { }
            return found;
        }
    }
}
