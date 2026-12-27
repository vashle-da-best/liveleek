using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;

namespace Liveleek {
    /// What a mod's DLL says about itself: the DLLs it imports and the names it exports. Read
    /// from the file's own tables; nothing is loaded or run.
    internal sealed class PeInfo {
        internal readonly HashSet<string> Imports=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        internal readonly HashSet<string> Exports=new HashSet<string>(StringComparer.Ordinal);
        internal bool Valid, X64;
        /// Its text names ViceHook.dll and what that offers: it asks for ViceHook while it runs, which the import table does not show.
        internal bool AsksHook;
        /// It works only beside a ViceHook; and it is a page of Kerosene's menu, which Kerosene starts.
        internal bool Hooked => AsksHook || Addon || Imports.Contains("ViceHook.dll");
        internal bool Addon => Exports.Contains("kerosene_addon_init");

        internal static PeInfo Read(string path) {
            var info=new PeInfo();
            try {
                using(var file=new FileStream(path,FileMode.Open,FileAccess.Read,FileShare.Read))
                using(var r=new BinaryReader(file)) {
                    info.Parse(file,r);
                    if(path.EndsWith(".asi",StringComparison.OrdinalIgnoreCase) && file.Length<=128L<<20) {
                        file.Position=0; string all=Encoding.Latin1.GetString(r.ReadBytes((int)file.Length));
                        info.AsksHook=Holds(all,"ViceHook.dll") && Holds(all,"scriptRegister");
                    }
                }
            } catch(Exception e) when(e is IOException || e is ArgumentException || e is UnauthorizedAccessException) { }
            return info;
        }
        /// As plain text or as UTF-16.
        static bool Holds(string all,string text) { return all.Contains(text,StringComparison.OrdinalIgnoreCase) || all.Contains(String.Join("\0",text.ToCharArray()),StringComparison.OrdinalIgnoreCase); }
        void Parse(FileStream file,BinaryReader r) {
            Func<long,byte[]> at4=pos=>{ file.Position=pos; return r.ReadBytes(4); };
            Func<long,uint> u32=pos=>{ var b=at4(pos); return b.Length==4 ? BitConverter.ToUInt32(b,0) : 0; };
            Func<long,ushort> u16=pos=>(ushort)u32(pos);
            if(file.Length<0x40 || u16(0)!=0x5A4D) return;
            long pe=u32(0x3C);
            if(pe<=0 || pe+0x108>file.Length || u32(pe)!=0x4550) return;
            X64=u16(pe+4)==0x8664; Valid=true;
            int count=Math.Min((int)u16(pe+6),96); int size=u16(pe+20); long opt=pe+24;
            long dirs=opt+(u16(opt)==0x20B ? 112 : 96);
            var sections=new List<uint[]>();
            for(int i=0;i<count;i++) { long s=opt+size+i*40L; sections.Add(new[]{u32(s+12),Math.Max(u32(s+8),u32(s+16)),u32(s+20)}); }
            Func<uint,long> offset=rva=>{
                foreach(var s in sections) if(rva>=s[0] && rva<(ulong)s[0]+s[1]) return (long)rva-s[0]+s[2];
                return -1;
            };
            Func<uint,string> text=rva=>{
                long pos=offset(rva); if(pos<0 || pos>=file.Length) return "";
                file.Position=pos; var b=new StringBuilder();
                for(int i=0;i<256;i++) { int c=file.ReadByte(); if(c<=0) break; b.Append((char)c); }
                return b.ToString();
            };
            long exports=offset(u32(dirs));
            if(u32(dirs)!=0 && exports>=0) {
                uint names=Math.Min(u32(exports+24),20000u); long list=offset(u32(exports+32));
                for(uint i=0;i<names && list>=0;i++) Exports.Add(text(u32(list+i*4)));
            }
            long imports=offset(u32(dirs+8));
            if(u32(dirs+8)!=0 && imports>=0)
                for(int i=0;i<512;i++) { uint name=u32(imports+i*20L+12); if(name==0) break; Imports.Add(text(name)); }
        }
    }

    /// A release that needs more than the general rules: which asset, where its files go.
    public sealed class ModRecipe {
        public string Id { get; set; }
        /// The asset to take, as a pattern of its name.
        public string Asset { get; set; }
        /// Optional install kind override ("companion", "installer", "extract-root", etc.).
        public string Kind { get; set; }
        /// For companion recipes: "before" or "handoff"; without one it waits for the player ("manual").
        public string CompanionMode { get; set; }
        /// "from" (a file, or a folder ending in /) to its place in the profile's folder.
        public Dictionary<string,string> Files { get; set; }
        /// Other files of the release the mod is not whole without: a pattern of the name -> the folder
        /// (ending in /) in the profile's folder. An archive is unpacked there.
        public Dictionary<string,string> Assets { get; set; }
        public List<string> Needs { get; set; }
        /// Why it cannot be installed by a launcher, said to the player.
        public string Blocked { get; set; }
    }

    /// The recipes: Resources/mod-recipes.json, and a newer copy of it when one was fetched
    /// (ModCatalog), so a new mod's odd layout does not need a new launcher.
    public sealed class ModRecipes {
        /// The layout of the file this launcher reads; a file with a higher one is left alone.
        internal const int Format=1;
        public int Schema { get; set; }
        /// Which copy is newer.
        public int Revision { get; set; }
        public List<ModRecipe> Mods { get; set; }
        internal ModRecipe For(string id) { return Mods==null ? null : Mods.FirstOrDefault(x=>x!=null && x.Id==id); }
        internal static ModRecipes Parse(string json) {
            var read=new JsonCodec().Deserialize<ModRecipes>(json);
            if(read==null || read.Schema!=Format || read.Mods==null) throw new InvalidDataException("Not a list of mod recipes this Liveleek reads.");
            foreach(var recipe in read.Mods) if(recipe!=null)
                foreach(string place in (recipe.Files??new Dictionary<string,string>()).Values.Concat((recipe.Assets??new Dictionary<string,string>()).Values)) if(!ModPaths.Safe(place.TrimEnd('/'),true)) throw new InvalidDataException("A mod recipe leaves the profile's folder.");
            return read;
        }
    }

    /// Names from a release, a recipe or a share code, before they become paths.
    internal static class ModPaths {
        static readonly Regex Device=new Regex(@"^(con|prn|aux|nul|com\d|lpt\d)(\.|$)",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant);
        /// Whether `path` ('/' separated) stays under the folder it is put in, on Windows.
        internal static bool Safe(string path,bool allowEmpty=false) {
            if(String.IsNullOrEmpty(path)) return allowEmpty;
            if(path.Length>220 || path[0]=='/') return false;
            foreach(string part in path.Split('/'))
                if(part.Length==0 || part=="." || part==".." || part.EndsWith(".",StringComparison.Ordinal) || part.EndsWith(" ",StringComparison.Ordinal) ||
                    part.IndexOfAny(Path.GetInvalidFileNameChars())>=0 || Device.IsMatch(part)) return false;
            return true;
        }
    }

    /// Where each file of an unpacked release goes in a profile's folder, which stands in for the
    /// folder of larp.exe: proxy DLLs at the top, mods\ for the runtime's own loader, plugins\ and
    /// scripts\ for VISE.
    internal sealed class ModLayout {
        /// file in the release -> place in the profile's folder ('/' separated).
        internal readonly Dictionary<string,string> Files=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        internal readonly SortedSet<string> Needs=new SortedSet<string>(StringComparer.Ordinal);
        /// Its .asi needs ViceHook.dll and the release ships none: it goes beside whichever ViceHook the profile has.
        internal bool WantsViceHook;
        /// True when this release ships standalone mods/ViceHook.dll.
        internal bool HasViceHook;
        /// Effective install kind used to build this layout.
        internal string InstallKind=ModInstallKind.Mods;
        /// For companion apps: relative path (under tools/<id>/) to the main executable.
        internal string ToolExe;
        /// For external installers: relative path (under tools/<id>/installer/) to the .exe/.msi.
        internal string InstallerFile;
        /// For companion apps: "before", "handoff" or "manual".
        internal string CompanionMode;
        /// Loadable files the rules did not place, said to the player.
        internal readonly List<string> LeftOut=new List<string>();
        /// Why it cannot be installed; null when it can.
        internal string Refused;

        internal const string Vise="vise", ReShade="reshade", Kerosene="kerosene";
        /// The names the runtime loads from the profile's folder: PROXIES in apps/larp/src/mod_profile.rs.
        internal static readonly string[] Proxies={"dxgi.dll","d3d12.dll","d3d11.dll","version.dll","winmm.dll","dinput8.dll","dsound.dll","winhttp.dll","wininet.dll","hid.dll","xinput1_4.dll","xinput1_3.dll","xinput9_1_0.dll"};
        static readonly string[] Anchors={"mods","plugins","scripts","packages","profiles","reshade-shaders"};
        /// Folders of a release that are not the mod: its source, documentation, tools and setup.
        static readonly HashSet<string> NotTheMod=new HashSet<string>(StringComparer.OrdinalIgnoreCase) {
            "source","src","docs","doc","licenses","licences","license","examples","optional","setup","installer","sdk","tests","server","linux","runtime","__macosx" };
        static readonly HashSet<string> Scripts=new HashSet<string>(StringComparer.OrdinalIgnoreCase) {
            ".bat",".cmd",".ps1",".sh",".msi",".vbs",".lnk",".reg",".pdb",".url" };
        static readonly HashSet<string> Papers=new HashSet<string>(StringComparer.OrdinalIgnoreCase) { ".md",".html",".pdf",".sha256" };

        internal static string Ext(string path) { return Path.GetExtension(path).ToLowerInvariant(); }
        static string Name(string path) { return path.Substring(path.LastIndexOf('/')+1); }
        static string Folder(string path) { int i=path.LastIndexOf('/'); return i<0 ? "" : path.Substring(0,i); }
        static bool Under(string path,string folder) { return folder.Length==0 || path.StartsWith(folder+"/",StringComparison.OrdinalIgnoreCase); }
        static string Below(string path,string folder) { return folder.Length==0 ? path : path.Substring(folder.Length+1); }
        internal static bool Loadable(string path) { string e=Ext(path); return e==".asi" || e==".dll" || e==".luau" || e==".addon64"; }
        static bool IsProxy(string name) { return Proxies.Contains(name,StringComparer.OrdinalIgnoreCase); }

        /// VISE's own files inside another mod's release: that mod needs VISE, which the profile has once.
        static bool ViseOwn(string path) {
            string n=Name(path).ToLowerInvariant();
            return n=="vise_core.dll" || n=="vise.ini" || n=="vise-bundle.json" ||
                (n.StartsWith("vise-",StringComparison.Ordinal) && (n=="vise-luau.asi" || n=="vise-menu.asi" || n=="vise-mnk.asi" || n=="vise-vfs.asi" || n=="vise-textures.asi" || n=="vise-console.asi"));
        }

        internal static ModLayout Arrange(string id,IEnumerable<string> release,Func<string,PeInfo> look,ModRecipe recipe=null,string kindOverride=null,string defaultCompanionMode=null) {
            var layout=new ModLayout();
            var files=release.Select(x=>x.Replace('\\','/').TrimStart('/')).Where(x=>x.Length>0 && !x.EndsWith("/",StringComparison.Ordinal)).ToList();
            string mode=String.IsNullOrEmpty(kindOverride) || kindOverride==ModInstallKind.Auto ? null : kindOverride;
            if(mode==null && recipe!=null && !String.IsNullOrEmpty(recipe.Blocked)) { layout.Refused=recipe.Blocked; return layout; }
            if(mode==ModInstallKind.ServerOnly) { layout.Refused="This entry is a dedicated server or non-Windows package, not a game client mod."; return layout; }
            if(mode!=null) {
                if(id==Vise && mode==ModInstallKind.ExtractRoot) { layout.InstallKind=mode; layout.ByRoot(files); }
                else layout.ByOverride(id,files,look,mode,defaultCompanionMode);
                if(id==Vise && mode!=ModInstallKind.ExtractRoot && !IsVise(layout.Files.Values)) layout.Refused="VISE only works from the top of the profile's folder. Set \"Install as\" back to Auto.";
                if(recipe!=null && recipe.Needs!=null) foreach(string need in recipe.Needs) layout.Needs.Add(need);
                if(!ModInstallKind.IsTool(mode)) layout.FindNeeds(id,look);
                layout.HasViceHook=layout.Files.Values.Any(v=>v.Equals("mods/ViceHook.dll",StringComparison.OrdinalIgnoreCase));
                return layout;
            }
            if(recipe!=null && recipe.Files!=null && recipe.Files.Count>0) layout.ByRecipe(files,recipe);
            else if(id==Vise) layout.ByRoot(files);
            else if(!layout.ByPackage(id,files)) layout.ByRules(files,look);
            if(recipe!=null && recipe.Needs!=null) foreach(string need in recipe.Needs) layout.Needs.Add(need);
            layout.FindNeeds(id,look);
            layout.HasViceHook=layout.Files.Values.Any(v=>v.Equals("mods/ViceHook.dll",StringComparison.OrdinalIgnoreCase));
            layout.InstallKind=InferKind(id,layout.Files.Values);
            if(layout.Refused==null && !layout.Files.Values.Any(v=>Loadable(v) || IsProxy(Name(v))))
                layout.Refused=layout.Files.Count==0 ? Why(files) : "This release has data files but nothing the game can load.";
            return layout;
        }
        /// Whether these are VISE's files. Its Manager, a program of its own, once came in its place.
        internal static bool IsVise(IEnumerable<string> places) { return places.Contains("vise_core.dll",StringComparer.OrdinalIgnoreCase); }
        /// What a mod is by where its files go; also for a library entry of a launcher that kept no kind.
        internal static string InferKind(string id,ICollection<string> places) {
            if(id==Vise) return ModInstallKind.ExtractRoot;
            if(places.Any(v=>v.StartsWith("packages/",StringComparison.OrdinalIgnoreCase))) return ModInstallKind.VisePackage;
            if(places.Any(v=>Ext(v)==".addon64" || v.StartsWith("reshade-shaders/",StringComparison.OrdinalIgnoreCase) || (v.IndexOf('/')<0 && IsProxy(v)))) return ModInstallKind.Proxy;
            if(places.Any(v=>v.StartsWith("plugins/",StringComparison.OrdinalIgnoreCase))) return ModInstallKind.VisePlugin;
            if(places.Any(v=>v.StartsWith("scripts/",StringComparison.OrdinalIgnoreCase) && Ext(v)==".luau")) return ModInstallKind.ViseScript;
            if(places.Any(v=>v.StartsWith("mods/stream/",StringComparison.OrdinalIgnoreCase) || v.StartsWith("mods/textures/",StringComparison.OrdinalIgnoreCase))) return ModInstallKind.ExtractStream;
            return ModInstallKind.Mods;
        }
        static readonly Regex SkipToolExe=new Regex(@"(?i)(unins\d*|uninstall|crashpad|crashreporter|elevate|updater|vc_redist|webview2|dotnet|dxsetup|[-_]server(\.exe)?$)",RegexOptions.CultureInvariant);
        static readonly Regex Setup=new Regex(@"(?i)(setup|(?<!un)install)|\.msi$",RegexOptions.CultureInvariant);
        /// A setup program, by its file's name.
        internal static bool IsSetup(string path) { string e=Ext(path); return (e==".exe" || e==".msi") && Setup.IsMatch(Name(path)); }
        void ByOverride(string id,List<string> files,Func<string,PeInfo> look,string mode,string defaultCompanionMode) {
            InstallKind=mode;
            string top=CommonTop(files);
            if(mode==ModInstallKind.Companion) {
                var exes=new List<(string Place,string Rel)>();
                foreach(string file in files) {
                    string at=Below(file,top); if(at.Length==0) continue;
                    string place="tools/"+id+"/"+at;
                    Files[file]=place;
                    if(Ext(at)==".exe") exes.Add((place,at));
                }
                if(exes.Count==0) { Refused="No Windows executable (.exe) was found for this companion app."; return; }
                string flatId=Regex.Replace(id??"","[^a-z0-9]","").ToLowerInvariant();
                var chosen=exes.OrderBy(x=>SkipToolExe.IsMatch(Name(x.Rel)) || IsSetup(x.Rel)?1:0)
                    .ThenBy(x=>x.Rel.Split('/').Length)
                    .ThenByDescending(x=>flatId.Length>=3 && Regex.Replace(Name(x.Rel).ToLowerInvariant(),"[^a-z0-9]","").Contains(flatId)?1:0)
                    .ThenBy(x=>x.Rel.Length).First();
                ToolExe=chosen.Place;
                CompanionMode=String.IsNullOrEmpty(defaultCompanionMode) ? "manual" : defaultCompanionMode;
                return;
            }
            if(mode==ModInstallKind.Installer) {
                var setups=new List<(string Place,string Rel)>();
                foreach(string file in files) {
                    string at=Below(file,top); if(at.Length==0) continue;
                    string place="tools/"+id+"/installer/"+at;
                    Files[file]=place;
                    if(Ext(at)==".exe" || Ext(at)==".msi") setups.Add((place,at));
                }
                if(setups.Count==0) { Refused="No installer (.exe or .msi) was found in this release."; return; }
                var chosen=setups.OrderByDescending(x=>IsSetup(x.Rel)?1:0)
                    .ThenBy(x=>x.Rel.Split('/').Length).ThenBy(x=>x.Rel.Length).First();
                InstallerFile=chosen.Place;
                return;
            }
            // These three keep a mod's own folders; the chosen one is for what the rules find loose.
            // The "Extract archive" kinds are literal, as their names say.
            string into=mode==ModInstallKind.Mods ? "mods/" : mode==ModInstallKind.VisePlugin ? "plugins/" : mode==ModInstallKind.ViseScript ? "scripts/" : null;
            if(into!=null) {
                if(into!="mods/") Needs.Add(Vise);
                ByRules(files,look,into);
                if(Files.Count>0) return;
                LeftOut.Clear(); // Nothing the game loads by itself: the files as they are.
            }
            var usable=files.Where(x=>!Scripts.Contains(Ext(x)) && !Papers.Contains(Ext(x))).ToList();
            if(usable.Count==0) { Refused="This release has no files to extract for the selected install type."; return; }
            Func<string,string,string> stripPrefix=(at,prefix)=>at.StartsWith(prefix,StringComparison.OrdinalIgnoreCase) ? at.Substring(prefix.Length) : at;
            foreach(string file in usable) {
                string at=Below(file,top);
                if(at.Length==0 || Name(at).Equals("README.txt",StringComparison.OrdinalIgnoreCase)) continue;
                if(into!=null) { if(!ViseOwn(file)) Files[file]=at.IndexOf('/')>=0 && Anchors.Contains(at.Split('/')[0],StringComparer.OrdinalIgnoreCase) ? at : into+at; continue; }
                switch(mode) {
                    case ModInstallKind.ExtractRoot:
                        Files[file]=at; break;
                    case ModInstallKind.ExtractMods:
                        Files[file]="mods/"+stripPrefix(at,"mods/"); break;
                    case ModInstallKind.ExtractPlugins:
                        Files[file]="plugins/"+stripPrefix(at,"plugins/"); Needs.Add(Vise); break;
                    case ModInstallKind.VisePackage:
                        Files[file]="packages/"+id+"/"+at; Needs.Add(Vise); break;
                    case ModInstallKind.Proxy:
                        if(at.StartsWith("Shaders/",StringComparison.OrdinalIgnoreCase) || at.StartsWith("Textures/",StringComparison.OrdinalIgnoreCase)) Files[file]="reshade-shaders/"+at;
                        else if(at.StartsWith("reshade-shaders/",StringComparison.OrdinalIgnoreCase)) Files[file]=at;
                        else Files[file]=at;
                        break;
                    case ModInstallKind.ExtractStream:
                        if(Ext(at)==".dgtex") Files[file]="mods/textures/"+stripPrefix(stripPrefix(at,"mods/textures/"),"textures/");
                        else Files[file]="mods/stream/"+stripPrefix(stripPrefix(at,"mods/stream/"),"stream/");
                        Needs.Add(Vise);
                        break;
                    default:
                        Files[file]="mods/"+stripPrefix(at,"mods/"); break;
                }
            }
            if(Files.Count==0) Refused="Nothing could be placed with that install type.";
        }

        /// Puts another file of the release, unpacked in the folder `part`, under `to` (ModRecipe.Assets).
        internal void Beside(string part,List<string> names,string to) {
            string top=CommonTop(names);
            foreach(string name in names.Where(x=>!Scripts.Contains(Ext(x)))) { string at=Below(name,top); Files[part+"/"+name]=at.StartsWith(to,StringComparison.OrdinalIgnoreCase) ? at : to+at; }
        }

        static string Why(List<string> files) {
            if(files.Any(x=>Ext(x)==".exe")) return "This is a program of its own, or ships only as an installer. Liveleek doesn't run mod installers.";
            if(files.Any(x=>Scripts.Contains(Ext(x)))) return "This release is only an install script. Liveleek doesn't run mod scripts.";
            return "Nothing in this release can be loaded by the game.";
        }

        void ByRecipe(List<string> files,ModRecipe recipe) {
            string top=CommonTop(files);
            foreach(string file in files) {
                string at=Below(file,top);
                foreach(var pair in recipe.Files) {
                    if(pair.Key.EndsWith("/",StringComparison.Ordinal)) {
                        if(at.StartsWith(pair.Key,StringComparison.OrdinalIgnoreCase) && !Scripts.Contains(Ext(at))) { Files[file]=pair.Value+at.Substring(pair.Key.Length); break; }
                    } else if(at.Equals(pair.Key,StringComparison.OrdinalIgnoreCase)) { Files[file]=pair.Value; break; }
                }
            }
        }

        /// VISE's own bundle: the folder with vise_core.dll is the folder of larp.exe.
        void ByRoot(List<string> files) {
            string core=files.Where(x=>Name(x).Equals("vise_core.dll",StringComparison.OrdinalIgnoreCase)).OrderBy(x=>x.Length).FirstOrDefault();
            if(core==null) { Refused="This VISE release has no vise_core.dll."; return; }
            string root=Folder(core);
            foreach(string file in files.Where(x=>Under(x,root))) {
                string at=Below(file,root), first=at.Split('/')[0];
                bool own=at.IndexOf('/')<0 ? Ext(at)==".dll" || Ext(at)==".ini" || Ext(at)==".json" : first=="compat" || Anchors.Contains(first,StringComparer.OrdinalIgnoreCase);
                if(own && !Papers.Contains(Ext(at)) && Name(at)!="README.txt") Files[file]=at;
            }
        }

        /// A VISE package: a folder with a mod.json beside its scripts\ or plugins\.
        bool ByPackage(string id,List<string> files) {
            string manifest=files.Where(x=>Name(x).Equals("mod.json",StringComparison.OrdinalIgnoreCase) && !x.Split('/').Any(NotTheMod.Contains)).OrderBy(x=>x.Split('/').Length).FirstOrDefault();
            if(manifest==null) return false;
            string root=Folder(manifest);
            var own=files.Where(x=>Under(x,root)).ToList();
            if(!own.Any(x=>Ext(x)==".luau" && Below(x,root).StartsWith("scripts/",StringComparison.OrdinalIgnoreCase))) return false;
            string name=root.Length==0 ? id : Name(root);
            foreach(string file in own.Where(x=>!Scripts.Contains(Ext(x)))) Files[file]="packages/"+name+"/"+Below(file,root);
            return true;
        }

        /// Which of several builds in one release: 0 for a folder named after this family of
        /// launchers, 1 for no name, 2 for one named after another launcher.
        internal static int Build(string folder) {
            if(Regex.IsMatch(folder,"(?i)(^|[^a-z])(larp|larpcity|cnf|liveleek)([^a-z]|$)")) return 0;
            return Regex.IsMatch(folder,"(?i)victory|darner|foxhound|pengvin|kelvaroq|revive|(^|[^a-z])vodka([^a-z]|$)") ? 2 : 1;
        }

        static string CommonTop(List<string> files) {
            string top="";
            while(true) {
                var firsts=files.Select(x=>Below(x,top)).Select(x=>x.IndexOf('/')<0 ? null : x.Substring(0,x.IndexOf('/'))).Distinct(StringComparer.OrdinalIgnoreCase).ToList();
                if(firsts.Count!=1 || firsts[0]==null || Anchors.Contains(firsts[0],StringComparer.OrdinalIgnoreCase)) return top;
                top=top.Length==0 ? firsts[0] : top+"/"+firsts[0];
            }
        }

        /// The part of `path` before its first mods\, plugins\, scripts\ or packages\ folder; null without one.
        static string AnchorPrefix(string path) {
            string[] parts=path.Split('/');
            for(int i=0;i<parts.Length-1;i++) {
                if(Anchors.Contains(parts[i],StringComparer.OrdinalIgnoreCase)) return String.Join("/",parts.Take(i));
                if(NotTheMod.Contains(parts[i])) return null;
            }
            return null;
        }

        /// `into`: the folder the player chose for the files that lie in none of their own.
        void ByRules(List<string> all,Func<string,PeInfo> look,string into=null) {
            bool hadVise=all.Any(x=>Name(x).Equals("vise_core.dll",StringComparison.OrdinalIgnoreCase));
            if(all.Any(ViseOwn)) Needs.Add(Vise);
            var files=all.Where(x=>!ViseOwn(x) && !Scripts.Contains(Ext(x)) && !Papers.Contains(Ext(x)) &&
                !(hadVise && (Name(x).Equals("xinput1_4.dll",StringComparison.OrdinalIgnoreCase) || (AnchorPrefix(x)!=null && Below(x,AnchorPrefix(x)).StartsWith("profiles/",StringComparison.OrdinalIgnoreCase))))).ToList();
            // A folder laid out as the game's: the prefix with something loadable in mods\, plugins\ or scripts\.
            Func<string,bool> carries=x=>{
                string prefix=AnchorPrefix(x); if(prefix==null) return false;
                string first=Below(x,prefix).Split('/')[0].ToLowerInvariant(), e=Ext(x);
                return first=="scripts" || first=="packages" ? e==".luau" : first=="mods" || first=="plugins" ? e==".asi" || e==".dll" : first=="reshade-shaders" && (e==".fx" || e==".fxh");
            };
            var roots=files.Where(carries).Select(AnchorPrefix).Distinct(StringComparer.OrdinalIgnoreCase)
                .OrderBy(Build).ThenBy(x=>x.Length==0 ? 0 : x.Split('/').Length).ThenBy(x=>x,StringComparer.OrdinalIgnoreCase).ToList();
            if(roots.Count>0) {
                string root=roots[0];
                foreach(string file in files) {
                    if(!Under(file,root)) continue;
                    string at=Below(file,root), first=at.Split('/')[0];
                    if(at.IndexOf('/')>=0 && Anchors.Contains(first,StringComparer.OrdinalIgnoreCase)) { if(Name(at)!="README.txt") Files[file]=first.ToLowerInvariant()+at.Substring(first.Length); }
                    // bin\ViceHook.dll beside mods\: the runtime's loader wants it in mods\.
                    else if(Name(at).Equals("ViceHook.dll",StringComparison.OrdinalIgnoreCase) && first.Equals("bin",StringComparison.OrdinalIgnoreCase)) Files[file]="mods/ViceHook.dll";
                    else if(at.IndexOf('/')<0 && Ext(at)==".addon64") Files[file]=at;
                    // A stand-in DLL at the top is part of the mod, but not an xinput1_4.dll that
                    // comes with a mods\ folder: that one only loads mods\, as the runtime does itself.
                    else if(at.IndexOf('/')<0 && IsProxy(at) && !(at.Equals("xinput1_4.dll",StringComparison.OrdinalIgnoreCase) && files.Any(x=>Under(x,root) && Below(x,root).StartsWith("mods/",StringComparison.OrdinalIgnoreCase)))) Files[file]=at.ToLowerInvariant();
                    else if(into!=null && at.IndexOf('/')<0 && !IsProxy(at) && !Reading(at)) Files[file]=LooseIn(at,into,into)+at;
                }
            } else Loose(files,look,into);
            foreach(string file in files)
                if(!Files.ContainsKey(file) && Loadable(file) && !file.Split('/').Any(NotTheMod.Contains) && !(IsProxy(Name(file)) && Files.Count>0)) LeftOut.Add(file);
        }

        /// No folder laid out as the game's: the loadable files nearest the top, with what is beside them.
        void Loose(List<string> files,Func<string,PeInfo> look,string into) {
            var found=files.Where(x=>Loadable(x) && !Folder(x).Split('/').Any(NotTheMod.Contains)).ToList();
            if(found.Count==0) return;
            var asi=found.Where(x=>Ext(x)!=".dll").ToList();
            var from=asi.Count>0 ? asi : found;
            string home=from.Select(Folder).Distinct(StringComparer.OrdinalIgnoreCase).OrderBy(Build).ThenBy(x=>x.Length==0 ? 0 : x.Split('/').Length).ThenBy(x=>x,StringComparer.OrdinalIgnoreCase).First();
            var here=from.Where(x=>Folder(x).Equals(home,StringComparison.OrdinalIgnoreCase)).ToList();
            // Only DLLs, with a program at that level or above it: the DLLs are the program's.
            if(asi.Count==0 && !here.Any(x=>IsProxy(Name(x))) && files.Any(x=>Ext(x)==".exe" && (Folder(x).Equals(home,StringComparison.OrdinalIgnoreCase) || Under(home,Folder(x))))) return;
            string place;
            if(into!=null) place=into;
            else if(here.Any(x=>Ext(x)==".addon64") || here.Any(x=>Ext(x)==".dll" && IsProxy(Name(x)))) place="";
            else if(here.Any(x=>Ext(x)==".luau") && !here.Any(x=>Ext(x)==".asi")) place="scripts/";
            else if(here.Any(x=>Ext(x)==".asi" && ForVise(look(x)))) place="plugins/";
            else place="mods/";
            // The same mod as an .asi and as a .dll: once is enough.
            var twice=new HashSet<string>(here.Where(x=>Ext(x)==".asi").Select(x=>Path.ChangeExtension(x,".dll")),StringComparer.OrdinalIgnoreCase);
            foreach(string file in files.Where(x=>Under(x,home) && !twice.Contains(x))) {
                string at=Below(file,home);
                if(at.Split('/').Take(at.Split('/').Length-1).Any(NotTheMod.Contains)) continue;
                if(at.IndexOf('/')<0 && Reading(at)) continue;
                Files[file]=LooseIn(at,place,into)+at;
            }
        }
        /// A text for the player, not a file of the mod.
        static bool Reading(string name) { return Ext(name)==".txt" && Regex.IsMatch(name,"(?i)readme|licen[cs]e|notice|changelog|install|credits") || Ext(name)==""; }
        /// VISE looks for scripts in scripts\ only, so a loose one goes there unless the player said mods\.
        static string LooseIn(string at,string place,string into) { return Ext(at)==".luau" && at.IndexOf('/')<0 && into!="mods/" ? "scripts/" : place; }

        /// An .asi VISE has to load: written for VISE's own SDK, or for ScriptHook-VI, which VISE runs.
        static bool ForVise(PeInfo pe) { return pe!=null && (pe.Exports.Contains("vise_plugin_init") || pe.Imports.Contains("ScriptHookVI.dll")); }

        void FindNeeds(string id,Func<string,PeInfo> look) {
            if(id!=Vise && Files.Values.Any(x=>x.StartsWith("plugins/",StringComparison.OrdinalIgnoreCase) || x.StartsWith("packages/",StringComparison.OrdinalIgnoreCase) ||
                (x.StartsWith("scripts/",StringComparison.OrdinalIgnoreCase) && Ext(x)==".luau"))) Needs.Add(Vise);
            if(id!=ReShade && Files.Values.Any(x=>Ext(x)==".addon64" || Ext(x)==".fx" || Ext(x)==".fxh")) Needs.Add(ReShade);
            Needs.Remove(id);
            WantsViceHook=Asks(id,Files.Values,place=>look(Files.First(x=>x.Value==place).Key),Needs);
        }
        /// Whether a mod with these files works only beside a ViceHook it does not ship. Also adds
        /// Kerosene to `needs` for a page of its menu. Not for .dll files: those seen wait for
        /// ViceHook themselves, and work from mods\ (x3GPS, x3Inferno).
        internal static bool Asks(string id,IEnumerable<string> places,Func<string,PeInfo> look,ICollection<string> needs) {
            if(places.Any(x=>Name(x).Equals("ViceHook.dll",StringComparison.OrdinalIgnoreCase))) return false;
            bool hooked=false;
            foreach(string place in places.Where(x=>Ext(x)==".asi" && x.StartsWith("mods/",StringComparison.OrdinalIgnoreCase))) {
                var pe=look(place); if(pe==null) continue;
                hooked|=pe.Hooked;
                if(pe.Addon && id!=Kerosene && !needs.Contains(Kerosene)) needs.Add(Kerosene);
            }
            return hooked;
        }
        /// Kerosene or a build of it under another name, as the runtime tells it.
        internal static bool IsKerosene(string place) {
            string n=Name(place).ToLowerInvariant();
            return n.EndsWith(".asi",StringComparison.Ordinal) && (n.StartsWith("kerosene",StringComparison.Ordinal) || n.StartsWith("ezkerosene",StringComparison.Ordinal));
        }
    }

    /// Which files of a release to download.
    internal static class ModAssets {
        static readonly Regex Never=new Regex(@"(?i)(^|[-_. ])(source|src|linux|macos|darwin|osx|ps5|ps4|aarch64|arm64|server|sdk|developer|devkit|android|corresponding)([-_. ]|\d|$)|sha256|sha-256|checksum|inventory|\.(elf|so|deb|rpm|dmg|appimage|sig|txt|md|png|ico|jpg|pdb|upd|bin|bat|cmd|sh|vbs|json|cs|dylib)$",RegexOptions.CultureInvariant);
        static readonly Regex StandardExt=new Regex(@"(?i)\.(zip|7z|rar|tar\.gz|tgz|tar\.zst|tar\.xz|tar\.bz2|asi|dll|luau|addon64|ini|dgtex)$",RegexOptions.CultureInvariant);
        static readonly Regex ToolExt=new Regex(@"(?i)\.(zip|7z|rar|tar\.gz|tgz|tar\.zst|tar\.xz|tar\.bz2|exe|msi)$",RegexOptions.CultureInvariant);
        internal static bool Usable(string name,string installKind=null) {
            if(Never.IsMatch(name)) return false;
            if(ModInstallKind.IsTool(installKind)) return ToolExt.IsMatch(name);
            return StandardExt.IsMatch(name);
        }
        /// A file that can be the mod itself; settings alone are not.
        internal static bool Ordinary(string name) { return Usable(name) && ModLayout.Ext(name)!=".ini"; }
        static readonly Regex OtherSystem=new Regex(@"(?i)(^|[-_. ])(linux|pengvin|macos|darwin|osx)([-_. ]|\d|$)|\.(elf|so|deb|rpm|dmg|appimage|flatpak|dylib)$",RegexOptions.CultureInvariant);
        /// Whether a release has files for another system and none for Windows.
        internal static bool NoWindowsBuild(IEnumerable<string> names) {
            var all=names.ToList();
            return all.Any(OtherSystem.IsMatch) && !all.Any(x=>!OtherSystem.IsMatch(x) && (Usable(x) || Usable(x,ModInstallKind.Companion)));
        }
        /// Files of the release that were not taken and may matter to the player: no checksums, sources,
        /// programs, or builds for another system or launcher.
        internal static IEnumerable<string> Unused(IEnumerable<string> names,ICollection<string> taken) {
            return names.Where(x=>!taken.Contains(x) && !Never.IsMatch(x) && !OtherSystem.IsMatch(x) && ModLayout.Ext(x)!=".exe" && ModLayout.Ext(x)!=".msi" && ModLayout.Build(x)!=2);
        }
        static readonly Regex Words=new Regex("[A-Za-z]{4,}|[A-Za-z0-9]{6,}",RegexOptions.CultureInvariant);

        internal static int Score(string name,string mod,string installKind=null) {
            string n=name.ToLowerInvariant(); int score=0;
            if(ModInstallKind.IsTool(installKind)) {
                if(installKind==ModInstallKind.Installer && (n.EndsWith(".msi",StringComparison.Ordinal) || Regex.IsMatch(n,"setup|install"))) score+=20;
                else if(installKind==ModInstallKind.Companion && n.EndsWith(".exe",StringComparison.Ordinal)) score+=ModLayout.IsSetup(n) ? -40 : 14;
                if(ModCatalog.ArchiveExtension(n)) score+=10;
                else if(n.EndsWith(".exe",StringComparison.Ordinal) || n.EndsWith(".msi",StringComparison.Ordinal)) score+=8;
            } else {
                if(n.EndsWith(".zip",StringComparison.Ordinal)) score+=6;
                else if(ModCatalog.ArchiveExtension(n)) score+=5;
                else if(n.EndsWith(".asi",StringComparison.Ordinal)) score+=4;
                else if(n.EndsWith(".addon64",StringComparison.Ordinal)) score+=1;
                if(Regex.IsMatch(n,"runner[-_ ]?bundle")) score+=20;
                if(Regex.IsMatch(n,"standalone|importer|devkit|-sdk")) score-=30;
                if(Regex.IsMatch(n,"(^|[-_. ])manager([-_. ]|$)")) score-=25;
                if(Regex.IsMatch(n,"setup|installer|update|lite")) score-=8;
            }
            if(Regex.IsMatch(n,"(^|[^a-z])(larp|larpcity|cnf|liveleek)([^a-z]|$)")) score+=30;
            if(Regex.IsMatch(n,"victory|darner|foxhound|pengvin|kelvaroq|revive")) score-=40;
            if(Regex.IsMatch(n,"(^|[-_. ])(chromium|runtimes)([-_. ]|$)")) score-=40;
            if(Regex.IsMatch(n,"win|x64")) score+=3;
            if(n.Contains("vodka")) score+=1;
            string flat=Regex.Replace(n,"[^a-z0-9]","");
            foreach(Match word in Words.Matches(mod??"")) if(flat.Contains(word.Value.ToLowerInvariant())) { score+=10; break; }
            return score;
        }

        /// Sets of files to try, best first. An archive (or tool executable) stands alone; loose files
        /// come together, with the settings that go with them.
        internal static List<List<string>> Candidates(IEnumerable<string> names,string mod,ModRecipe recipe,string installKind=null) {
            var all=names.ToList();
            if(recipe!=null && !String.IsNullOrEmpty(recipe.Asset)) {
                var named=all.Where(x=>Regex.IsMatch(x,recipe.Asset,RegexOptions.IgnoreCase|RegexOptions.CultureInvariant,TimeSpan.FromSeconds(1))).Take(1).ToList();
                if(named.Count==1) return new List<List<string>>{ named };
            }
            var usable=all.Where(x=>Usable(x,installKind)).ToList();
            var sets=usable.Where(x=>ModCatalog.ArchiveExtension(x) || (ModInstallKind.IsTool(installKind) && (ModLayout.Ext(x)==".exe" || ModLayout.Ext(x)==".msi")))
                .Select(x=>new{ files=new List<string>{x}, score=Score(x,mod,installKind) }).ToList();
            var loose=usable.Where(x=>ModLayout.Loadable(x) || ModLayout.Ext(x)==".dgtex").ToList();
            if(loose.Count>0) {
                var stems=new HashSet<string>(loose.Where(x=>ModLayout.Ext(x)==".asi").Select(Path.GetFileNameWithoutExtension),StringComparer.OrdinalIgnoreCase);
                loose=loose.Where(x=>ModLayout.Ext(x)!=".dll" || !stems.Contains(Path.GetFileNameWithoutExtension(x))).ToList();
                int score=loose.Max(x=>Score(x,mod,installKind));
                loose.AddRange(usable.Where(x=>ModLayout.Ext(x)==".ini"));
                sets.Add(new{ files=loose, score });
            }
            return sets.OrderByDescending(x=>x.score).ThenBy(x=>x.files[0].Length).Select(x=>x.files).ToList();
        }
    }
}
