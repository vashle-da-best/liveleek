using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Threading;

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
        /// Stopped part way, the next one goes on from there. `said`: how far it is, in percent.
        internal Plan Sync(ModProfile p,CancellationToken stop=default,Action<int> said=null) {
            lock(gate) {
                var plan=Make(p); string prof=ProfileFolder(p.Id), live=Live(p.Id); var placed=Placed(p.Id);
                Directory.CreateDirectory(live);
                var next=new Dictionary<string,PlacedFile>(StringComparer.OrdinalIgnoreCase);
                try {
                    Follow(p,plan,placed,live);
                    foreach(var pair in placed) {
                        stop.ThrowIfCancellationRequested();
                        if(plan.Files.TryGetValue(pair.Key,out var want) && want.Mod.Id==pair.Value.Mod) continue;
                        string file=At(prof,live,pair.Key);
                        if(pair.Value.Copy && Changed(file,pair.Value)) Newer(p.Id,pair.Value.Mod,pair.Key,file,Stash(p.Id,pair.Value.Mod,pair.Key),plan);
                        else if(File.Exists(file)) Delete(file);
                        Prune(pair.Key.StartsWith("tools/",StringComparison.OrdinalIgnoreCase) ? prof : live,Path.GetDirectoryName(file));
                    }
                    int done=0;
                    foreach(var pair in plan.Files) {
                        stop.ThrowIfCancellationRequested();
                        if(done++%64==0) said?.Invoke((int)(100L*done/plan.Files.Count));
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
                        if(old==null && !link && File.Exists(file)) Newer(p.Id,mod.Id,pair.Key,file,kept,plan);
                        if(File.Exists(file)) Delete(file);
                        // A copy when the disk has no hard links (exFAT).
                        if(!(link && CreateHardLinkW(file,from,IntPtr.Zero))) File.Copy(from,file,true);
                        if(!link) File.SetAttributes(file,FileAttributes.Normal);
                        var info=new FileInfo(file); long time=info.LastWriteTimeUtc.Ticks;
                        next[pair.Key]=new PlacedFile { Mod=mod.Id, Version=mod.Version, Size=info.Length, Time=time, Copy=!link };
                        if(!link && File.Exists(kept)) { File.Move(kept,file,true); Mark(file,next[pair.Key]); }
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
        /// A file that goes back to the player counts as changed, whatever its date.
        static void Mark(string file,PlacedFile placed) { if(!Changed(file,placed)) File.SetLastWriteTimeUtc(file,DateTime.UtcNow); }
        /// `from` in the place of `to`. Where both are there, the newer is used and the other goes to
        /// older\<mod>\ in the profile's folder: nothing a player or a mod wrote is lost.
        void Newer(string id,string mod,string place,string from,string to,Plan plan) {
            if(File.Exists(to)) {
                bool newer=File.GetLastWriteTimeUtc(from)>File.GetLastWriteTimeUtc(to);
                Apart(id,mod,place,newer ? to : from,plan);
                if(!newer) return;
            }
            MoveTo(from,to);
        }
        void Apart(string id,string mod,string place,string file,Plan plan) {
            string plain=Path.Combine(ProfileFolder(id),"older",mod,place.Replace('/','\\')), to=plain;
            for(int n=2;File.Exists(to);n++) to=plain+"."+n;
            Directory.CreateDirectory(Path.GetDirectoryName(to)); File.Move(file,to);
            plan.KeptOlder.Add(plan.Files.Values.Select(x=>x.Mod).FirstOrDefault(x=>x.Id==mod)?.Name ?? mod);
        }
        /// The same place under plugins\ for one under mods\, and the other way round; null elsewhere.
        static string Across(string place) {
            return place.StartsWith("mods/",StringComparison.OrdinalIgnoreCase) ? "plugins/"+place.Substring(5) : place.StartsWith("plugins/",StringComparison.OrdinalIgnoreCase) ? "mods/"+place.Substring(8) : null;
        }
        /// A mod for ViceHook works from mods\ or from plugins\, by which ViceHook the profile has
        /// (Make), and keeps its saves and settings beside itself. When it changes sides they go with
        /// it: those it shipped, those it made, and those that waited in stash\ while it was off.
        /// Also for a profile where 1.3.62 left some on the other side.
        void Follow(ModProfile p,Plan plan,Dictionary<string,PlacedFile> placed,string live) {
            string prof=ProfileFolder(p.Id);
            // Whose a name under mods\ or plugins\ is: a folder, or a file called after a mod's .asi or .dll.
            var owners=new Dictionary<string,List<(string Mod,bool Loads)>>(StringComparer.OrdinalIgnoreCase);
            foreach(var m in p.Mods) foreach(string file in Library(m.Id,m.Version)?.Files ?? new List<string>()) {
                if(Across(file)==null) continue;
                string rest=file.Substring(file.IndexOf('/')+1); int cut=rest.IndexOf('/'); string ext=ModLayout.Ext(rest);
                bool loads=cut<0 && (ext==".asi" || ext==".dll"); if(cut<0 && !loads) continue;
                string name=cut<0 ? Path.GetFileNameWithoutExtension(rest) : rest.Substring(0,cut);
                if(!owners.TryGetValue(name,out var list)) owners[name]=list=new List<(string,bool)>();
                if(!list.Contains((m.Id,loads))) list.Add((m.Id,loads));
            }
            foreach(var group in plan.Files.Where(x=>x.Value.File.StartsWith("mods/",StringComparison.OrdinalIgnoreCase)).GroupBy(x=>x.Value.Mod).ToList()) {
                var mod=group.Key;
                if(!mod.WantsViceHook && !mod.Files.Any(x=>x.Equals("mods/ViceHook.dll",StringComparison.OrdinalIgnoreCase))) continue;
                foreach(var pair in group) {
                    string here=pair.Key, there=Across(here); if(plan.Files.ContainsKey(there)) continue;
                    placed.TryGetValue(there,out var was); placed.TryGetValue(here,out var now);
                    if(was!=null && was.Mod!=mod.Id || now!=null && now.Mod!=mod.Id) continue;
                    string from=At(prof,live,there), to=At(prof,live,here), waits=Stash(p.Id,mod.Id,there); bool copy=!Linked.Contains(Path.GetExtension(here));
                    if(File.Exists(from) && (copy || was!=null)) {
                        if(was!=null && !Changed(from,was)) {
                            // As the launcher put it there. Where both sides have it, Sync removes this one.
                            if(!File.Exists(to) && now==null) { MoveTo(from,to); placed.Remove(there); placed[here]=was; }
                        } else {
                            if(!copy) Apart(p.Id,mod.Id,there,from,plan);
                            else if(now!=null && File.Exists(to) && !Changed(to,now)) { MoveTo(from,to); Mark(to,now); }
                            else { Newer(p.Id,mod.Id,there,from,to,plan); if(now==null && was!=null) placed[here]=was; }
                            placed.Remove(there);
                        }
                    }
                    if(!copy || !File.Exists(waits)) continue;
                    if(!File.Exists(to)) Newer(p.Id,mod.Id,there,waits,Stash(p.Id,mod.Id,here),plan);
                    else if(placed.TryGetValue(here,out now) && !Changed(to,now)) { MoveTo(waits,to); Mark(to,now); }
                    else Newer(p.Id,mod.Id,there,waits,to,plan);
                }
                string side=group.First().Key, root=side.Substring(0,side.IndexOf('/')+1), other=Across(root), old=At(prof,live,other.TrimEnd('/'));
                if(!Directory.Exists(old)) continue;
                Action<string> bring=file=>{
                    string there=other+Path.GetRelativePath(old,file).Replace('\\','/'), here=Across(there);
                    if(placed.ContainsKey(there) || placed.ContainsKey(here) || plan.Files.ContainsKey(there) || plan.Files.ContainsKey(here)) return;
                    Newer(p.Id,mod.Id,there,file,At(prof,live,here),plan);
                };
                var every=new EnumerationOptions { RecurseSubdirectories=true, AttributesToSkip=FileAttributes.ReparsePoint, IgnoreInaccessible=false };
                foreach(var name in owners.Where(x=>x.Value.Any(o=>o.Mod==mod.Id))) {
                    // ViceHook's own settings and log stay with it. A name two mods lay claim to is left alone.
                    if(name.Key.Equals("ViceHook",StringComparison.OrdinalIgnoreCase)) continue;
                    bool loads=name.Value.Contains((mod.Id,true));
                    if(name.Value.Any(o=>o.Mod!=mod.Id && (!loads || o.Loads))) continue;
                    string folder=Path.Combine(old,name.Key);
                    if(Directory.Exists(folder) && (File.GetAttributes(folder) & FileAttributes.ReparsePoint)==0) {
                        foreach(string file in Directory.GetFiles(folder,"*",every)) bring(file);
                        foreach(string empty in Directory.GetDirectories(folder,"*",every).OrderByDescending(x=>x.Length)) if(!Directory.EnumerateFileSystemEntries(empty).Any()) Directory.Delete(empty);
                        if(!Directory.EnumerateFileSystemEntries(folder).Any()) Directory.Delete(folder);
                    }
                    if(loads) foreach(string file in Directory.GetFiles(old)) {
                        // Radio.ini and Radio_state.json of Radio.asi, but not what is called after Radio_Two.asi.
                        string called=Path.GetFileName(file);
                        if(called.Length<=name.Key.Length || !called.StartsWith(name.Key,StringComparison.OrdinalIgnoreCase) || Char.IsLetterOrDigit(called[name.Key.Length]) || ModLayout.Loadable(called)) continue;
                        if(owners.Any(x=>x.Key.Length>name.Key.Length && called.StartsWith(x.Key,StringComparison.OrdinalIgnoreCase) && x.Value.Any(o=>o.Mod!=mod.Id))) continue;
                        bring(file);
                    }
                }
            }
        }
        /// ReShade looks for effects where its settings say: beside itself, where they are installed.
        /// VISE finds its scripts through its folder watch (`enable_luau_watch`): with that off it starts
        /// none at all, and every mod in scripts/ is dead without a word in its log. Launchers of
        /// 1.3.63's test builds switched it off, so it is put back where a mod has a script.
        static void Defaults(string live,Plan plan) {
            string settings=Path.Combine(live,"ReShade.ini");
            if(plan.Files.TryGetValue("dxgi.dll",out var proxy) && proxy.Mod.Id==ModLayout.ReShade && !File.Exists(settings))
                Install.Write(settings,"[GENERAL]\r\nEffectSearchPaths=.\\reshade-shaders\\Shaders\\**\r\nTextureSearchPaths=.\\reshade-shaders\\Textures\\**\r\nPresetPath=.\\ReShadePreset.ini\r\n");
            string viseIni=Path.Combine(live,"vise.ini");
            if(plan.Files.ContainsKey("vise_core.dll") && plan.Files.Any(x=>Script(x.Key) && x.Value.Mod.Id!=ModLayout.Vise) && File.Exists(viseIni)) {
                try {
                    string raw=File.ReadAllText(viseIni);
                    string updated=ModIni.Change(raw,"vise","enable_luau_watch","true");
                    if(updated!=null && updated!=raw) File.WriteAllText(viseIni,updated);
                } catch(IOException) { } catch(UnauthorizedAccessException) { }
            }
        }
        static bool Script(string place) {
            return place.EndsWith(".luau",StringComparison.OrdinalIgnoreCase) && (place.StartsWith("scripts/",StringComparison.OrdinalIgnoreCase) || place.StartsWith("packages/",StringComparison.OrdinalIgnoreCase));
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
                var places=mod.Enabled ? null : all.Value.Files.Where(x=>x.Value.Mod.Id==mod.Id).SelectMany(x=>new[]{ x.Key, Across(x.Key) }).Where(x=>x!=null).ToList();
                foreach(var file in Configs(p,mod.Id,places).Where(x=>!x.Shipped)) CopyTo(At(Live(from),file.Place),At(Live(to),file.Place));
            }
        }

        /// What the runtime wrote of its last start with this profile: files that did not load, and
        /// the one that was loading when the game ended.
        internal List<(string File,string Mod,string Problem)> LoadProblems(string id) {
            var found=new List<(string,string,string)>(); string report=Path.Combine(Live(id),"load-report.json");
            if(!File.Exists(report)) return found;
            string stamp=Stamp(report)+Stamp(PlacedList(id));
            lock(problems) if(problems.TryGetValue(id,out var have) && have.Stamp==stamp) return have.Found;
            try {
                var placed=Placed(id);
                using(var doc=System.Text.Json.JsonDocument.Parse(File.ReadAllText(report))) {
                    bool done=doc.RootElement.GetProperty("done").GetBoolean();
                    foreach(var f in doc.RootElement.GetProperty("files").EnumerateArray()) {
                        string file=f.GetProperty("file").GetString()??"", state=f.GetProperty("state").GetString(), mod=placed.TryGetValue(file,out var p) ? p.Mod : "";
                        if(state=="failed") { uint code=f.GetProperty("error").GetUInt32(); found.Add((file,mod,Reason(code)+(Blocked(code) && mod==ModLayout.Vise ? ", so VISE and every mod that needs it did not run" : ""))); }
                        else if(state=="loading" && !done) found.Add((file,mod,"the game closed while it was loading"));
                    }
                }
                lock(problems) problems[id]=(stamp,found);
            } catch(Exception e) when(ModCatalog.Ordinary(e)) { }
            return found;
        }
        readonly Dictionary<string,(string Stamp,List<(string File,string Mod,string Problem)> Found)> problems=new Dictionary<string,(string,List<(string,string,string)>)>(StringComparer.Ordinal);
        static string Stamp(string file) { var info=new FileInfo(file); return info.Exists ? info.LastWriteTimeUtc.Ticks+"/"+info.Length+"|" : "-|"; }
        static bool Blocked(uint code) { return code==225 || code==226; }
        static string Reason(uint code) {
            return Blocked(code) ? "your virus protection blocked it" : code==126 ? "a DLL it needs is missing (Windows error 126)" : code==193 ? "it is not a 64-bit Windows DLL" : "Windows error "+code;
        }
    }
}
