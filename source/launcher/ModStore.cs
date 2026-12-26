using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text.RegularExpressions;
using System.Threading;

namespace Liveleek {
    /// One version of a mod in the library: mods\library\<id>\<version>\mod.json, its files in
    /// files\ laid out as in a profile's folder.
    public sealed class LibraryMod {
        public string Id { get; set; }
        public string Name { get; set; }
        public string Repo { get; set; }
        public string Version { get; set; }
        public List<ModAsset> Assets { get; set; }
        /// Its files by their place in a profile's folder ('/' separated).
        public List<string> Files { get; set; }
        public List<string> Needs { get; set; }
        public bool WantsViceHook { get; set; }
        public bool HasViceHook { get; set; }
        public string InstallKind { get; set; }
        public string ToolExe { get; set; }
        public string InstallerFile { get; set; }
        public string CompanionMode { get; set; }
        public List<string> LeftOut { get; set; }
        public string Added { get; set; }
        internal string Folder;
        internal string PathOf(string place) { return Path.Combine(Folder,"files",place.Replace('/','\\')); }
    }
    /// A mod in a profile: which version, and whether it is on.
    public sealed class ProfileMod {
        public string Id { get; set; }
        public string Name { get; set; }
        public string Version { get; set; }
        public bool Enabled { get; set; }
        /// Added because another mod needs it, not by the player.
        public bool Auto { get; set; }
        /// The version before the last change of version, for going back.
        public string Previous { get; set; }
        /// Player dropdown override ("auto"/null, "mods", "companion", "installer", "extract-root", ...).
        public string InstallKind { get; set; }
        /// For companion apps: null (use detected default), "before", "handoff" (e.g. 6MP), or "manual".
        public string CompanionMode { get; set; }
        /// Optional: close a "before" companion automatically when larp exits.
        public bool CloseCompanionWithGame { get; set; }
    }
    public sealed class ModProfile {
        public string Id { get; set; }
        public string Name { get; set; }
        /// When both VISE and a standalone ViceHook mod (e.g. Kerosene) are on:
        /// "bridge" (default, routes ViceHook .asi through VISE's single hook & DX12 overlay)
        /// or "standalone" (keeps mods/ViceHook.dll and turns off VISE's duplicate bridge & vise-menu).
        public string ViseCoexist { get; set; }
        public List<ProfileMod> Mods { get; set; }
        internal ProfileMod Find(string id) { return Mods.FirstOrDefault(x=>x.Id==id); }
    }

    /// The library and the profiles. Each profile's folder is built in ModLive.cs.
    ///
    /// mods\library\<id>\<version>\   a mod's files, once for all profiles
    /// mods\profiles\<id>\            profile.json, placed.json, stash\ and live\
    /// live\ is what LARP_MOD_PROFILE names: the runtime and the mods see it as the program's
    /// folder. Nothing is put in bin\ or the game's folder.
    internal sealed partial class ModStore {
        internal readonly string Root;
        readonly object gate=new object();
        internal ModStore(string installRoot) { Root=Path.Combine(installRoot,"mods"); }
        internal string LibraryRoot => Path.Combine(Root,"library");
        internal string ProfilesRoot => Path.Combine(Root,"profiles");
        internal string ProfileFolder(string id) { if(!SafeName(id)) throw new ArgumentException("Unknown profile."); return Path.Combine(ProfilesRoot,id); }
        internal string Live(string id) { return Path.Combine(ProfileFolder(id),"live"); }
        /// The folder the runtime is given for the profile `id`; null without such a profile.
        internal string LiveFor(string id) { return SafeName(id) && File.Exists(Path.Combine(ProfilesRoot,id,"profile.json")) ? Live(id) : null; }
        static bool SafeName(string id) { return id!=null && Regex.IsMatch(id,@"^[a-z0-9][a-z0-9-]{0,40}\z"); }

        // ---- Profiles -------------------------------------------------------------------------

        /// Held for one read or write of a profile.json: the page reads them while the worker writes.
        /// Not `gate`, which the worker holds as long as it copies files.
        readonly object profileFiles=new object();
        /// The file's text. Another program (a virus scanner, a backup) may have it open for a moment.
        static string ReadProfile(string file) {
            for(int again=0;;again++) try { return File.ReadAllText(file); } catch(IOException) when(again<10) { Thread.Sleep(20); }
        }
        internal List<ModProfile> Profiles() { return Profiles(out _); }
        /// `every`: no profile was left out because its file could not be read.
        internal List<ModProfile> Profiles(out bool every) {
            var list=new List<ModProfile>(); every=true;
            if(Directory.Exists(ProfilesRoot)) foreach(string folder in Directory.GetDirectories(ProfilesRoot)) {
                string file=Path.Combine(folder,"profile.json");
                if(!SafeName(Path.GetFileName(folder))) continue;
                try {
                    // Looked for under the lock too: while a profile is replaced there is a moment without the file.
                    string text; lock(profileFiles) { if(!File.Exists(file)) continue; text=ReadProfile(file); }
                    var p=new JsonCodec().Deserialize<ModProfile>(text);
                    if(p==null) { every=false; continue; }
                    p.Id=Path.GetFileName(folder); p.Name=CleanName(p.Name);
                    p.Mods=(p.Mods??new List<ProfileMod>()).Where(x=>x!=null && ModCatalog.SafeId(x.Id) && !String.IsNullOrEmpty(x.Version)).ToList();
                    list.Add(p);
                } catch(Exception e) when(ModCatalog.Ordinary(e)) { every=false; }
            }
            return list.OrderBy(x=>x.Name,StringComparer.CurrentCultureIgnoreCase).ToList();
        }
        internal ModProfile Profile(string id) { return Profiles().FirstOrDefault(x=>x.Id==id) ?? throw new ArgumentException("That profile is gone."); }
        internal static string CleanName(string name) {
            string text=Regex.Replace(name??"",@"\p{C}+"," ").Trim();
            if(text.Length>40) text=text.Substring(0,40).Trim();
            return text.Length==0 ? "My mods" : text;
        }
        internal void Save(ModProfile p) { lock(gate) lock(profileFiles) Install.Write(Path.Combine(ProfileFolder(p.Id),"profile.json"),new JsonCodec().Serialize(p)); }
        /// Changes the profile as it is on disk now, so two changes at once both hold.
        internal ModProfile Change(string id,Action<ModProfile> change) { lock(gate) { var p=Profile(id); change(p); Save(p); return p; } }
        internal ModProfile Create(string name) {
            lock(gate) {
                name=CleanName(name); var taken=new HashSet<string>(Profiles().Select(x=>x.Name),StringComparer.CurrentCultureIgnoreCase);
                string free=name; for(int i=2;taken.Contains(free);i++) free=CleanName(name.Length>35?name.Substring(0,35):name)+" "+i;
                string stem=Regex.Replace(free.ToLowerInvariant(),"[^a-z0-9]+","-").Trim('-');
                if(stem.Length==0) stem="profile"; if(stem.Length>28) stem=stem.Substring(0,28).Trim('-');
                string id=stem; for(int i=2;Directory.Exists(Path.Combine(ProfilesRoot,id));i++) id=stem+"-"+i;
                var p=new ModProfile { Id=id, Name=free, Mods=new List<ProfileMod>() }; Save(p); return p;
            }
        }
        internal ModProfile Duplicate(string id) {
            lock(gate) {
                var from=Profile(id); var p=Create(from.Name+" copy");
                p.ViseCoexist=from.ViseCoexist;
                p.Mods=from.Mods.Select(x=>new ProfileMod { Id=x.Id, Name=x.Name, Version=x.Version, Enabled=x.Enabled, Auto=x.Auto, Previous=x.Previous,
                    InstallKind=x.InstallKind, CompanionMode=x.CompanionMode, CloseCompanionWithGame=x.CloseCompanionWithGame }).ToList();
                Save(p); CarrySettings(id,p.Id); return p;
            }
        }
        internal void Rename(string id,string name) { Change(id,p=>p.Name=CleanName(name)); }
        /// To the Recycle Bin: a profile's folder can hold saves and settings of its mods.
        internal void DeleteProfile(string id) {
            Profile(id);
            Microsoft.VisualBasic.FileIO.FileSystem.DeleteDirectory(ProfileFolder(id),Microsoft.VisualBasic.FileIO.UIOption.OnlyErrorDialogs,Microsoft.VisualBasic.FileIO.RecycleOption.SendToRecycleBin);
        }

        // ---- Library --------------------------------------------------------------------------

        static string Short(string text,int length) { return Convert.ToHexString(SHA256.HashData(Install.Utf8.GetBytes(text))).Substring(0,length).ToLowerInvariant(); }
        internal static string VersionFolder(string version) {
            string text=Regex.Replace(version??"",@"[^A-Za-z0-9._+-]","_").Trim('.',' ');
            if(text.Length>60) text=text.Substring(0,60).TrimEnd('.');
            // Two tags that read the same as folders stay apart.
            return text==version && ModPaths.Safe(text) ? text : (text.Length==0?"v":text)+"-"+Short(version??"",8)+"_";
        }
        string LibraryFolder(string id,string version) { if(!ModCatalog.SafeId(id)) throw new ArgumentException("Unknown mod."); return Path.Combine(LibraryRoot,id,VersionFolder(version)); }
        readonly Dictionary<string,LibraryMod> read=new Dictionary<string,LibraryMod>(StringComparer.OrdinalIgnoreCase);
        internal LibraryMod Library(string id,string version) {
            string folder=LibraryFolder(id,version), file=Path.Combine(folder,"mod.json");
            lock(gate) {
                if(!File.Exists(file)) { read.Remove(folder); return null; }
                if(read.TryGetValue(folder,out var have)) return have;
                try {
                    var mod=new JsonCodec().Deserialize<LibraryMod>(File.ReadAllText(file));
                    if(mod==null || mod.Id!=id || mod.Version!=version || mod.Files==null || mod.Files.Any(x=>!ModPaths.Safe(x))) return null;
                    mod.Folder=folder; mod.Needs=mod.Needs??new List<string>(); mod.LeftOut=mod.LeftOut??new List<string>(); mod.Assets=mod.Assets??new List<ModAsset>();
                    return read[folder]=mod;
                } catch(Exception e) when(ModCatalog.Ordinary(e)) { return null; }
            }
        }
        /// The versions of `id` in the library.
        internal List<string> Versions(string id) {
            var found=new List<string>();
            string folder=ModCatalog.SafeId(id) ? Path.Combine(LibraryRoot,id) : null;
            if(folder!=null && Directory.Exists(folder)) foreach(string f in Directory.GetDirectories(folder)) {
                try { var mod=new JsonCodec().Deserialize<LibraryMod>(File.ReadAllText(Path.Combine(f,"mod.json"))); if(mod!=null) found.Add(mod.Version); }
                catch(Exception e) when(ModCatalog.Ordinary(e)) { }
            }
            return found;
        }

        /// Puts `release` of `mod` in the library: downloads each candidate until one has something
        /// the game (or companion/installer flow) can use, checks its SHA-256, unpacks it and lays
        /// it out. Nothing is run. `pinned`: exactly these files, as a share code names them.
        internal LibraryMod Fetch(CatalogMod mod,ModRelease release,ModRecipe recipe,bool pinned,Action<string,int> said,CancellationToken cancel,string kindOverride=null,string readme=null) {
            bool explicitKind=!String.IsNullOrEmpty(kindOverride) && kindOverride!=ModInstallKind.Auto;
            var classified=ModClassifier.Classify(mod,recipe,new List<ModRelease>{release},readme);
            string effectiveOverride=explicitKind ? kindOverride : (ModInstallKind.IsTool(classified.Kind) ? classified.Kind : null);
            var have=Library(mod.Id,release.Tag);
            if(have!=null) {
                bool sameMode=!explicitKind || String.Equals(have.InstallKind,kindOverride,StringComparison.OrdinalIgnoreCase);
                if(sameMode) {
                    if(!pinned || Same(have.Assets,release.Assets)) return have;
                    throw new InvalidDataException(mod.Name+" "+release.Tag+" on this PC is not the file the code names: its SHA-256 differs.");
                }
            }
            bool own=mod.Forge=="reshade" || mod.Branch!=null;
            string work=Path.Combine(Root,"temp",Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(work);
            try {
                string assetKind=effectiveOverride ?? classified.Kind;
                var sets=pinned || own ? new List<List<string>>{ release.Assets.Select(x=>x.Name).ToList() }
                    : ModAssets.Candidates(release.Assets.Select(x=>x.Name),mod.Name+" "+mod.Id,recipe,assetKind);
                string why=release.Assets.Count==0 ? mod.Name+" "+release.Tag+" has no files to download." :
                    mod.Name+" "+release.Tag+" has no Windows files Liveleek can install for the chosen install type. Try another option in the Install as dropdown.";
                if(!explicitKind && recipe!=null && !String.IsNullOrEmpty(recipe.Blocked)) { sets.Clear(); why=recipe.Blocked; }
                int attempt=0;
                foreach(var set in sets.Take(3)) {
                    string raw=Path.Combine(work,"raw"+attempt++); var names=new List<string>(); var assets=new List<ModAsset>();
                    Directory.CreateDirectory(raw);
                    foreach(string name in set) {
                        var asset=release.Assets.First(x=>x.Name==name);
                        if(!ModPaths.Safe(name) || name.Contains('/')) throw new InvalidDataException("A file of this release has a name Windows cannot use.");
                        string file=Path.Combine(work,"get",name);
                        string sha=ModCatalog.Download(asset,file,(done,total)=>said("Downloading "+mod.Name+" · "+Size(done)+(total>0?" of "+Size(total):""),total>0?(int)(done*100/total):-1),cancel);
                        assets.Add(new ModAsset { Name=name, Sha256=sha, Size=new FileInfo(file).Length, Url=asset.Url });
                        said("Unpacking "+mod.Name,-1);
                        if(own || ModCatalog.ArchiveExtension(name)) names.AddRange(ModCatalog.Unpack(file,raw,cancel));
                        else { File.Move(file,Path.Combine(raw,name),true); names.Add(name); }
                        ModCatalog.TryDelete(file);
                    }
                    var layout=Lay(mod,names,raw,recipe,effectiveOverride,classified.CompanionMode);
                    if(layout.Refused!=null && effectiveOverride==null && names.Any(n=>ModLayout.Ext(n)==".exe" || ModLayout.Ext(n)==".msi")) {
                        // Release archive turned out to contain a standalone app or installer: auto-classify as companion/installer.
                        string fallbackKind=names.Any(n=>ModLayout.Ext(n)==".msi" || Regex.IsMatch(n,"(?i)(setup|install).*\\.exe$")) ? ModInstallKind.Installer : ModInstallKind.Companion;
                        layout=Lay(mod,names,raw,recipe,fallbackKind,classified.CompanionMode);
                    }
                    if(layout.Refused!=null) { why=mod.Name+": "+layout.Refused; continue; }
                    return Keep(mod,release.Tag,layout,raw,work,assets);
                }
                throw new InvalidDataException(why);
            } finally { Clear(work); }
        }
        static bool Same(List<ModAsset> have,List<ModAsset> want) {
            return want.All(x=>String.IsNullOrEmpty(x.Sha256) || have.Any(y=>x.Sha256.Equals(y.Sha256,StringComparison.OrdinalIgnoreCase)));
        }
        internal static ModLayout Lay(CatalogMod mod,List<string> names,string raw,ModRecipe recipe,string kindOverride=null,string defaultCompanionMode=null) {
            if((String.IsNullOrEmpty(kindOverride) || kindOverride==ModInstallKind.Auto) && (mod.Forge=="reshade" || mod.Branch!=null)) {
                var layout=new ModLayout { InstallKind=ModInstallKind.Proxy };
                foreach(string name in names) {
                    if(mod.Forge=="reshade") { if(name.Equals("ReShade64.dll",StringComparison.OrdinalIgnoreCase)) layout.Files[name]="dxgi.dll"; continue; }
                    string at=name.Substring(name.IndexOf('/')+1);
                    if(at.StartsWith("Shaders/",StringComparison.OrdinalIgnoreCase) || at.StartsWith("Textures/",StringComparison.OrdinalIgnoreCase)) layout.Files[name]="reshade-shaders/"+at;
                }
                if(mod.Branch!=null) layout.Needs.Add(ModLayout.ReShade);
                if(layout.Files.Count==0) layout.Refused="This version has nothing to install.";
                return layout;
            }
            var looked=new Dictionary<string,PeInfo>(StringComparer.OrdinalIgnoreCase);
            return ModLayout.Arrange(mod.Id,names,name=>{
                if(!looked.TryGetValue(name,out var pe)) looked[name]=pe=PeInfo.Read(Path.Combine(raw,name.Replace('/','\\')));
                return pe;
            },recipe,kindOverride,defaultCompanionMode);
        }
        LibraryMod Keep(CatalogMod mod,string version,ModLayout layout,string raw,string work,List<ModAsset> assets) {
            string staged=Path.Combine(work,"mod"); var files=new SortedSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach(var pair in layout.Files) {
                if(!ModPaths.Safe(pair.Value) || !files.Add(pair.Value)) continue;
                string to=Path.Combine(staged,"files",pair.Value.Replace('/','\\'));
                Directory.CreateDirectory(Path.GetDirectoryName(to));
                File.Move(Path.Combine(raw,pair.Key.Replace('/','\\')),to);
            }
            var entry=new LibraryMod { Id=mod.Id, Name=mod.Name, Repo=mod.Repo, Version=version, Assets=assets, Files=files.ToList(), Needs=layout.Needs.ToList(),
                WantsViceHook=layout.WantsViceHook, HasViceHook=layout.HasViceHook, InstallKind=layout.InstallKind, ToolExe=layout.ToolExe, InstallerFile=layout.InstallerFile,
                CompanionMode=layout.CompanionMode, LeftOut=layout.LeftOut, Added=DateTime.UtcNow.ToString("o") };
            Install.Write(Path.Combine(staged,"mod.json"),new JsonCodec().Serialize(entry));
            string folder=LibraryFolder(mod.Id,version);
            lock(gate) {
                Directory.CreateDirectory(Path.GetDirectoryName(folder));
                // Left by an install that did not finish: it has no readable mod.json.
                if(Directory.Exists(folder)) Directory.Delete(folder,true);
                Directory.Move(staged,folder);
                read.Remove(folder);
            }
            return Library(mod.Id,version) ?? throw new IOException("The mod library could not be written.");
        }
        static void Clear(string folder) { try { if(Directory.Exists(folder)) Directory.Delete(folder,true); } catch(IOException) { } catch(UnauthorizedAccessException) { } }
        internal static string Size(long bytes) { return bytes>=1L<<20 ? (bytes/1048576.0).ToString(bytes>=100L<<20?"0":"0.0",System.Globalization.CultureInfo.InvariantCulture)+" MB" : Math.Max(1,bytes>>10)+" KB"; }
        /// Removes library versions no profile names, now or as the one to go back to. They can be downloaded again.
        internal void Tidy() {
            lock(gate) {
                // A profile that cannot be read may still name them: nothing is removed.
                var profiles=Profiles(out bool every); if(!every) return;
                var used=new HashSet<string>(profiles.SelectMany(p=>p.Mods).SelectMany(x=>new[]{x.Version,x.Previous}.Where(v=>!String.IsNullOrEmpty(v)).Select(v=>x.Id+"|"+v)),StringComparer.Ordinal);
                if(Directory.Exists(LibraryRoot)) foreach(string mod in Directory.GetDirectories(LibraryRoot).Select(Path.GetFileName).Where(ModCatalog.SafeId))
                    foreach(string version in Versions(mod)) if(!used.Contains(mod+"|"+version)) { string folder=LibraryFolder(mod,version); read.Remove(folder); Clear(folder); }
            }
        }

        // ---- What a profile comes to ----------------------------------------------------------

        internal sealed class CompanionEntry {
            internal string Id, Name, ExePath, Mode;
            internal bool CloseWithGame;
        }
        internal sealed class Plan {
            /// place -> the mod whose file it is, and that mod's own name for it.
            internal readonly SortedDictionary<string,(LibraryMod Mod,string File)> Files=new SortedDictionary<string,(LibraryMod,string)>(StringComparer.OrdinalIgnoreCase);
            /// Mods that others in the profile need and it does not have on: need -> who needs it.
            internal readonly SortedDictionary<string,List<string>> Missing=new SortedDictionary<string,List<string>>(StringComparer.Ordinal);
            /// Two mods with the same file: (place, whose is used, whose is not).
            internal readonly List<(string Place,string Used,string Other)> Clashes=new List<(string,string,string)>();
            /// Mods that are on and whose files are not on this PC.
            internal readonly List<ProfileMod> Absent=new List<ProfileMod>();
            /// True when both VISE and a standalone ViceHook mod (e.g. Kerosene) are enabled together.
            internal bool HasViseAndViceHook;
            /// Effective VISE + ViceHook co-existence mode ("bridge" or "standalone").
            internal string ViseCoexistMode;
            /// Helpful co-existence notes shown in My mods.
            internal readonly List<string> Notes=new List<string>();
            /// Enabled companion apps staged under <profile>/tools/<id>/.
            internal readonly List<CompanionEntry> Companions=new List<CompanionEntry>();
        }
        internal Plan Make(ModProfile p) {
            var plan=new Plan(); var on=new List<(ProfileMod Pm,LibraryMod Lib)>();
            foreach(var mod in p.Mods.Where(x=>x.Enabled)) { var have=Library(mod.Id,mod.Version); if(have==null) plan.Absent.Add(mod); else on.Add((mod,have)); }
            bool hasVise=on.Any(x=>x.Lib.Id==ModLayout.Vise || x.Lib.Files.Any(f=>f.Equals("vise_core.dll",StringComparison.OrdinalIgnoreCase)));
            bool hasViseBridge=on.Any(x=>x.Lib.Files.Any(f=>f.Equals("ViceHook.dll",StringComparison.OrdinalIgnoreCase)));
            bool hasStandaloneHook=on.Any(x=>x.Lib.Files.Any(f=>f.Equals("mods/ViceHook.dll",StringComparison.OrdinalIgnoreCase)));
            plan.HasViseAndViceHook=hasVise && hasStandaloneHook;
            string coexist=String.IsNullOrEmpty(p.ViseCoexist) ? "bridge" : p.ViseCoexist;
            // Only bridge when VISE actually ships its root ViceHook.dll compatibility bridge.
            bool bridgeViseAndHook=plan.HasViseAndViceHook && coexist=="bridge" && hasViseBridge;
            bool standaloneViseAndHook=plan.HasViseAndViceHook && !bridgeViseAndHook;
            plan.ViseCoexistMode=bridgeViseAndHook ? "bridge" : standaloneViseAndHook ? "standalone" : null;
            if(bridgeViseAndHook)
                plan.Notes.Add("VISE + ViceHook bridge active: ViceHook mods (such as Kerosene) run through VISE's single hook & DX12 overlay to avoid dual-hook lag and keep DLSS Frame Generation fast.");
            else if(standaloneViseAndHook)
                plan.Notes.Add("Standalone ViceHook mode: VISE's duplicate root ViceHook bridge and vise-menu overlay are off so Kerosene owns F4 without dual-hook conflicts.");

            // ViceHook loads the .asi files beside it. Without standalone ViceHook active, VISE stands in for it.
            bool activeStandaloneHook=hasStandaloneHook && !bridgeViseAndHook;
            Action<string,string> needs=(what,who)=>{
                if(p.Mods.Any(x=>x.Enabled && x.Id==what)) return;
                if(!plan.Missing.TryGetValue(what,out var list)) plan.Missing[what]=list=new List<string>();
                if(!list.Contains(who)) list.Add(who);
            };
            string profFolder=SafeName(p.Id) ? ProfileFolder(p.Id) : null;
            foreach(var item in on) {
                var pm=item.Pm; var mod=item.Lib;
                bool shipsStandaloneHook=mod.Files.Any(f=>f.Equals("mods/ViceHook.dll",StringComparison.OrdinalIgnoreCase));
                bool move=(mod.WantsViceHook || (bridgeViseAndHook && shipsStandaloneHook)) && !activeStandaloneHook;
                foreach(string need in mod.Needs) needs(need,mod.Name);
                if(move) needs(ModLayout.Vise,mod.Name);
                if(mod.InstallKind==ModInstallKind.Companion && !String.IsNullOrEmpty(mod.ToolExe) && profFolder!=null) {
                    string cMode=String.IsNullOrEmpty(pm.CompanionMode) ? (String.IsNullOrEmpty(mod.CompanionMode) ? "before" : mod.CompanionMode) : pm.CompanionMode;
                    plan.Companions.Add(new CompanionEntry { Id=mod.Id, Name=mod.Name, ExePath=Path.Combine(profFolder,mod.ToolExe.Replace('/','\\')), Mode=cMode, CloseWithGame=pm.CloseCompanionWithGame });
                }
                foreach(string file in mod.Files) {
                    // VISE + ViceHook co-existence: never stage two ViceHook.dll copies together.
                    if(bridgeViseAndHook && file.Equals("mods/ViceHook.dll",StringComparison.OrdinalIgnoreCase)) continue;
                    if(standaloneViseAndHook && mod.Id==ModLayout.Vise && (file.Equals("ViceHook.dll",StringComparison.OrdinalIgnoreCase) || file.Equals("plugins/vise-menu.asi",StringComparison.OrdinalIgnoreCase))) continue;

                    string place=move && file.StartsWith("mods/",StringComparison.OrdinalIgnoreCase) ? "plugins/"+file.Substring(5) : file;
                    if(!plan.Files.TryGetValue(place,out var other)) { plan.Files[place]=(mod,file); continue; }
                    if(SameFile(other.Mod.PathOf(other.File),mod.PathOf(file))) continue;
                    // The newer DLL serves both; anything else, the later mod in the profile.
                    bool later=ModLayout.Ext(place)!=".dll" || !NewerFile(other.Mod.PathOf(other.File),mod.PathOf(file));
                    plan.Clashes.Add(later ? (place,mod.Name,other.Mod.Name) : (place,other.Mod.Name,mod.Name));
                    if(later) plan.Files[place]=(mod,file);
                }
            }
            return plan;
        }
        static bool SameFile(string a,string b) {
            var x=new FileInfo(a); var y=new FileInfo(b);
            if(!x.Exists || !y.Exists || x.Length!=y.Length) return false;
            using(var f=x.OpenRead()) using(var g=y.OpenRead()) return SHA256.HashData(f).AsSpan().SequenceEqual(SHA256.HashData(g));
        }
        static bool NewerFile(string a,string b) {
            try {
                var x=FileVersionInfo.GetVersionInfo(a); var y=FileVersionInfo.GetVersionInfo(b);
                return new Version(x.FileMajorPart,x.FileMinorPart,x.FileBuildPart,x.FilePrivatePart)>new Version(y.FileMajorPart,y.FileMinorPart,y.FileBuildPart,y.FilePrivatePart);
            } catch(Exception e) when(e is IOException || e is ArgumentException) { return false; }
        }
    }
}
