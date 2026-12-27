using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;

namespace Liveleek {
    /// What the Mods page does and shows: the catalog, the library and the profiles together.
    /// Anything that downloads or unpacks runs one at a time on a worker; the page asks for
    /// View() and never waits.
    internal sealed partial class ModManager {
        internal readonly ModStore Store;
        internal readonly ModCatalog Catalog;
        readonly Install install;
        readonly Func<Profile> settings;
        readonly Action save;
        /// Whether the game is running: its profile's folder is left alone until it closes.
        readonly Func<bool> running;
        readonly object gate=new object();
        // The worker's job, as the page shows it.
        string jobText, jobMod; int jobPercent=-1; CancellationTokenSource jobStop; bool busy; int jobsDone;
        // One message for the page; its number tells a new one from one already shown.
        string said; bool failed; int saidNumber;
        // Of the worker's job: it has come to placing files, and what to add to its message.
        bool placing; string after;
        // What to say when the job is stopped, where "Stopped." is not enough.
        string halted;
        // What the page is looking at.
        string search="", category="all", sort="popular"; bool everyBuild; int limit=24;
        string open; bool openLoading; string openProblem, openReadme; List<ModRelease> openReleases;
        readonly Dictionary<string,string> pendingKind=new Dictionary<string,string>(StringComparer.Ordinal);
        SharedProfile code; string shareText, shareName;
        // A code is being installed: a program it brings starts only by hand, whatever its recipe says.
        bool fromCode;
        // Mods of a code whose version is gone, until the player takes the newest or leaves them out.
        string lostProfile; List<SharedMod> lost=new List<SharedMod>();
        bool refreshing; string refreshProblem;
        string planKey; ModStore.Plan plan;

        internal ModManager(Install install,Func<Profile> settings,Action save,Func<bool> running) {
            this.install=install; this.settings=settings; this.save=save; this.running=running;
            Store=new ModStore(install.Root); Catalog=new ModCatalog(Path.Combine(Store.Root,"catalog"));
        }
        /// Also a game that PLAY.cmd or another window started, which `running` does not know of.
        internal bool GameRuns { get { return running() || Liveleek.Install.RuntimeProcesses.Any(SaveSearch.ProcessNames().Contains); } }
        internal bool Busy { get { lock(gate) return busy; } }
        internal ModProfile Active { get { string id=settings().ModProfile; return String.IsNullOrEmpty(id) ? null : Store.Profiles().FirstOrDefault(x=>x.Id==id); } }
        void Tell(string text,bool failure=false) { lock(gate) { said=text; failed=failure; saidNumber++; } }
        void Progress(string text,int percent) { lock(gate) { jobText=text; jobPercent=percent; } }
        void Activate(string id) { settings().ModProfile=id; save(); }

        /// Runs `work` on the worker; one at a time.
        internal Task Run(string text,string mod,Action<CancellationToken> work) {
            CancellationTokenSource stop;
            lock(gate) {
                if(busy) throw new InvalidOperationException("Wait for the mod that is installing now.");
                busy=true; placing=false; after=halted=null; jobText=text; jobMod=mod; jobPercent=-1; jobStop=stop=new CancellationTokenSource();
            }
            return Task.Run(()=>{
                int before; lock(gate) before=saidNumber;
                try { work(stop.Token); if(after!=null) lock(gate) { said=(saidNumber==before ? "" : said+" ")+after; if(saidNumber==before) { failed=false; saidNumber++; } } }
                catch(OperationCanceledException) { Tell(placing ? "Stopped. The files that are missing are put in place when you press Play." : halted ?? "Stopped."); }
                catch(Exception e) when(ModCatalog.Ordinary(e)) { Tell(e.Message,true); }
                finally { lock(gate) { busy=false; jobText=null; jobMod=null; jobStop=null; planKey=null; jobsDone++; } stop.Dispose(); }
            });
        }

        // ---- Versions -------------------------------------------------------------------------

        static int[] Numbers(string version) {
            return Regex.Matches(version??"",@"\d+").Take(6).Select(x=>Int32.TryParse(x.Value,out int n)?n:Int32.MaxValue).ToArray();
        }
        /// Below 0 when `a` is an earlier version than `b`, by the numbers in their names.
        internal static int Compare(string a,string b) {
            int[] x=Numbers(a), y=Numbers(b);
            for(int i=0;i<Math.Max(x.Length,y.Length);i++) { int c=(i<x.Length?x[i]:0).CompareTo(i<y.Length?y[i]:0); if(c!=0) return c; }
            return 0;
        }
        /// The version to offer someone who has `current`; null when there is none newer.
        internal static string UpdateFor(CatalogMod mod,string current) {
            if(mod==null || String.IsNullOrEmpty(mod.Latest) || mod.Latest==current) return null;
            return mod.Branch==null && Compare(mod.Latest,current)<0 ? null : mod.Latest;
        }
        /// What "Install" takes: the version PortWatch gives as the latest, else the newest full
        /// release, else the newest of any kind.
        internal static ModRelease Newest(CatalogMod mod,List<ModRelease> releases) {
            return releases.FirstOrDefault(x=>x.Tag==mod.Latest) ?? releases.FirstOrDefault(x=>!x.Pre) ?? releases.FirstOrDefault();
        }

        // ---- Installing -----------------------------------------------------------------------

        ModProfile Target() {
            var p=Active; if(p!=null) return p;
            p=Store.Profiles().FirstOrDefault() ?? Store.Create("My mods"); Activate(p.Id); return p;
        }
        /// The install type for `version` of `id`, asked for as `kind` by a code or because another mod needs it. The
        /// library holds one layout of a version for every profile, so one that `others` use stays as it is.
        /// Noted: what they have written down for it. Who: they, when that is not the type asked for.
        (string Kind,string Noted,List<string> Who) Settled(string id,string version,string kind,IEnumerable<ModProfile> others) {
            var have=Store.Library(id,version); var use=have==null ? new List<ModProfile>() : others.Where(x=>x.Find(id)?.Version==version).ToList();
            if(use.Count==0) return (kind,null,new List<string>());
            string laid=ModStore.LaidAs(have,use.Select(x=>x.Find(id).InstallKind).FirstOrDefault(k=>k==have.InstallKind));
            return (laid,laid,laid==(String.IsNullOrEmpty(kind) ? ModInstallKind.Auto : kind) ? new List<string>() : use.Select(x=>x.Name).ToList());
        }
        static string Stays(string mod,List<string> who) { return mod+" stays as it is installed in "+These(who)+"."; }
        /// The type to write down for `got`: the one asked for, or the one it was left in (Settled).
        static string Laid(LibraryMod got,string kind) { return String.IsNullOrEmpty(got.RequestedKind) || got.RequestedKind==(String.IsNullOrEmpty(kind) ? ModInstallKind.Auto : kind) ? kind : got.RequestedKind; }
        /// `beside`: the profile it is for, when it was not the player who chose the type (Settled).
        LibraryMod Get(string id,string version,CancellationToken stop,string kindOverride=null,string beside=null) {
            var mod=Catalog.Find(id) ?? throw new InvalidDataException(id+" is no longer listed on PortWatch.");
            Progress("Looking up "+mod.Name,-1);
            string wanted=String.IsNullOrEmpty(kindOverride) ? ModInstallKind.Auto : kindOverride, noted=Active?.Find(id)?.InstallKind;
            if(version!=null) {
                var have=Store.Library(id,version);
                if(have!=null && ModStore.LaidAs(have,noted)==wanted) return have;
            }
            var releases=Catalog.Releases(mod);
            if(version!=null && releases.All(x=>x.Tag!=version) || version==null && mod.Latest.Length>0 && releases.All(x=>x.Tag!=mod.Latest)) releases=Catalog.Releases(mod,true);
            var release=version==null ? Newest(mod,releases) : releases.FirstOrDefault(x=>x.Tag==version);
            if(release==null) throw new InvalidDataException(version==null ? mod.Name+" has no release to download yet." : mod.Name+" "+version+" is no longer offered by its author.");
            if(beside!=null) {
                var settled=Settled(id,release.Tag,kindOverride,Store.Profiles().Where(x=>x.Id!=beside));
                if(settled.Who.Count>0 && !String.IsNullOrEmpty(kindOverride)) Note(Stays(mod.Name,settled.Who));
                kindOverride=settled.Kind; noted=settled.Noted ?? noted;
            }
            string readme=null; lock(gate) if(open==id) readme=openReadme;
            return Store.Fetch(mod,release,Catalog.Recipe(id),false,Progress,stop,kindOverride,readme,noted);
        }
        void Put(ModProfile p,LibraryMod mod,bool auto,string kindOverride=null) {
            var have=p.Find(mod.Id);
            string keptKind=String.IsNullOrEmpty(kindOverride) || kindOverride==ModInstallKind.Auto ? null : kindOverride;
            if(have==null) p.Mods.Add(new ProfileMod { Id=mod.Id, Name=mod.Name, Version=mod.Version, Enabled=true, Auto=auto, InstallKind=keptKind,
                CompanionMode=fromCode && mod.InstallKind==ModInstallKind.Companion ? "manual" : null, CompanionChosen=fromCode && mod.InstallKind==ModInstallKind.Companion });
            else {
                // An older launcher's guess of when to start it goes; a choice that differs from it was the player's.
                if(!have.CompanionChosen && !String.IsNullOrEmpty(have.CompanionMode)) {
                    var old=have.Version==mod.Version ? null : Store.Library(have.Id,have.Version);
                    if(old!=null && old.CompanionMode!=have.CompanionMode) have.CompanionChosen=true; else have.CompanionMode=null;
                }
                if(have.Version!=mod.Version) { have.Previous=have.Version; have.Version=mod.Version; }
                have.Name=mod.Name; if(!auto) have.Auto=false;
                if(kindOverride!=null) have.InstallKind=keptKind;
            }
        }
        string NameOf(string id) { var mod=Catalog.Find(id); return mod==null ? id : mod.Name; }
        void Place(string profile,CancellationToken stop) {
            if(GameRuns) return; // Launch does it for the next session.
            Progress("Preparing the profile",-1); placing=true;
            Note(Older(Store.Sync(Store.Profile(profile),stop,percent=>Progress("Preparing the profile",percent)))); Store.Tidy();
            ViseBridge.Sync(install,settings(),Store);
        }
        /// Said once, when files of a mod were found on both sides (ModStore.Follow).
        internal static string Older(ModStore.Plan plan) {
            return plan.KeptOlder.Count==0 ? null : String.Join(" and ",plan.KeptOlder)+" had some files twice. The newer ones are used, and the others are kept in the folder \"older\" of the profile.";
        }
        internal Task Install(string id,string version,string kindOverride=null) {
            var mod=Catalog.Find(id) ?? throw new ArgumentException("That mod is no longer listed.");
            if(!ModInstallKind.ValidOverride(kindOverride)) throw new ArgumentException("Unknown install type.");
            string profile=Target().Id;
            string chosenKind=kindOverride;
            if(chosenKind==null) {
                var existing=Store.Profile(profile).Find(id);
                // A type that is only selected on the mod's page does not change one that is installed.
                if(existing!=null) chosenKind=existing.InstallKind; else lock(gate) pendingKind.TryGetValue(id,out chosenKind);
            }
            return Run("Installing "+mod.Name,id,stop=>{
                var got=Get(id,version,stop,chosenKind);
                var before=Store.Profile(profile).Find(id); string was=before==null ? null : before.Version;
                HashSet<string> not; lock(gate) pendingNot.TryGetValue(id,out not);
                Store.Change(profile,p=>{ Put(p,got,false,chosenKind ?? ModInstallKind.Auto); Wanted(p,id); if(before==null && not!=null) p.Find(id).NotNeeded=not.ToList(); });
                lock(gate) { pendingKind.Remove(id); pendingNot.Remove(id); }
                Needs(profile,stop,new[]{id}); Place(profile,stop);
                if(got.InstallKind==ModInstallKind.Installer)
                    Tell(mod.Name+" "+got.Version+" is downloaded. "+Checked(got)+" Click Run installer when ready.");
                else if(got.InstallKind==ModInstallKind.Companion) {
                    string mode=ModStore.CompanionModeOf(Store.Profile(profile).Find(id),got);
                    Tell(mod.Name+" "+got.Version+" is installed as a companion app. "+(mode=="handoff" ? "Play starts it in place of the game." : mode=="before" ? "It starts with Play, before the game." : "It does not start by itself; choose when under Companion launch."));
                } else {
                    // The library holds one layout of a version, for every profile.
                    var others=was==got.Version ? Store.Profiles().Where(x=>x.Id!=profile && x.Mods.Any(m=>m.Id==id && m.Version==got.Version)).Select(x=>x.Name).ToList() : new List<string>();
                    Tell(mod.Name+" "+got.Version+(was==null?" is installed.":was==got.Version?" layout updated.":" replaced "+was+".")+(others.Count>0?" The same goes for "+String.Join(", ",others)+".":"")+(GameRuns?" It loads the next time you play.":""));
                }
            });
        }
        /// What is known of the download's SHA-256, for the player.
        static string Checked(LibraryMod mod) {
            return mod.Assets.FirstOrDefault()?.Compared==true ? "It matches the checksum its host published." : "Liveleek had no checksum from its host to compare it with.";
        }
        /// What is selected on the mod's page. It counts, and is saved, once it is applied (Install).
        internal void SetInstallKind(string id,string kind) {
            if(!ModCatalog.SafeId(id) || !ModInstallKind.ValidOverride(kind)) throw new ArgumentException("Unknown install type.");
            lock(gate) pendingKind[id]=String.IsNullOrEmpty(kind) ? ModInstallKind.Auto : kind;
        }
        internal void SetCompanionMode(string id,string mode,bool? closeWithGame) {
            var p=Active ?? throw new InvalidOperationException("Choose a profile first.");
            if(mode!=null && mode!="before" && mode!="handoff" && mode!="manual") throw new ArgumentException("Unknown companion launch mode.");
            Store.Change(p.Id,x=>{
                var m=x.Find(id) ?? throw new ArgumentException("That mod is not in this profile.");
                if(mode!=null) { m.CompanionMode=mode; m.CompanionChosen=true; }
                if(closeWithGame.HasValue) m.CloseCompanionWithGame=closeWithGame.Value;
            });
            lock(gate) planKey=null;
        }
        internal Task SetViseCoexist(string mode) {
            var p=Active ?? throw new InvalidOperationException("Choose a profile first.");
            if(mode!="bridge" && mode!="standalone") throw new ArgumentException("Unknown VISE co-existence mode.");
            return Run("Updating VISE + ViceHook mode",null,stop=>{
                Store.Change(p.Id,x=>x.ViseCoexist=mode);
                Place(p.Id,stop);
                var now=Store.Make(Store.Profile(p.Id));
                Tell(now.ViseCoexistMode=="bridge" ? "VISE Bridge is on. "+now.HookMod+" runs through VISE's own ViceHook."
                    : mode=="bridge" ? "This VISE has no ViceHook of its own, so the other one stays in use."
                    : "Standalone ViceHook is on. VISE's own ViceHook bridge is off; its menu stays.");
            });
        }
        internal List<ModStore.CompanionEntry> ActiveCompanions() {
            var p=Active; if(p==null) return new List<ModStore.CompanionEntry>();
            return Store.Make(p).Companions;
        }
        internal (string ExePath,string Name,string Kind) ResolveTool(string id,bool installer) {
            var p=Active ?? throw new InvalidOperationException("Choose a profile first.");
            var pm=p.Find(id) ?? throw new ArgumentException("That mod is not in this profile.");
            // The files of a mod that is off are not in the profile, and Repair does not bring them.
            if(!pm.Enabled) throw new InvalidOperationException("Turn "+pm.Name+" on first.");
            var lib=Store.Library(pm.Id,pm.Version) ?? throw new InvalidOperationException("Its files are not on this PC. Repair the profile first.");
            string rel=installer ? lib.InstallerFile : lib.ToolExe;
            if(String.IsNullOrEmpty(rel) || !ModPaths.Safe(rel)) throw new InvalidOperationException(installer ? "This mod has no installer file." : "This mod has no companion executable.");
            string full=Path.Combine(Store.ProfileFolder(p.Id),rel.Replace('/','\\'));
            if(!File.Exists(full)) {
                if(GameRuns) throw new InvalidOperationException("Close the game first. "+pm.Name+" is put in place at the next start.");
                Store.Sync(p);
            }
            if(!File.Exists(full)) throw new FileNotFoundException("The file is missing from the profile. Try Repair.");
            return (full,pm.Name,lib.InstallKind);
        }
        internal Task UpdateAll() {
            var p=Active ?? throw new InvalidOperationException("Choose a profile first.");
            var list=p.Mods.Where(x=>UpdateFor(Catalog.Find(x.Id),x.Version)!=null).ToList();
            if(list.Count==0) throw new InvalidOperationException("Every mod is up to date.");
            return Run("Updating mods",null,stop=>{
                var problems=new List<string>(); int done=0;
                foreach(var mod in list) {
                    lock(gate) jobMod=mod.Id;
                    try { var got=Get(mod.Id,Catalog.Find(mod.Id).Latest,stop,mod.InstallKind); Store.Change(p.Id,x=>{ if(x.Find(mod.Id)!=null) Put(x,got,x.Find(mod.Id).Auto,mod.InstallKind); }); done++; }
                    catch(Exception e) when(ModCatalog.Ordinary(e) && !(e is OperationCanceledException)) { problems.Add(e.Message); }
                }
                // Only updates were asked for: what a page names besides is a question in My mods.
                Needs(p.Id,stop,new string[0]); Place(p.Id,stop);
                Tell((done==1?"1 mod was updated.":done+" mods were updated.")+(problems.Count>0?" "+String.Join(" ",problems):""),problems.Count>0);
            });
        }
        internal Task Toggle(string id,bool on) {
            var p=Active ?? throw new InvalidOperationException("Choose a profile first.");
            if(p.Find(id)==null) throw new ArgumentException("That mod is not in this profile.");
            return Run((on?"Turning on ":"Turning off ")+p.Find(id).Name,id,stop=>{
                Store.Change(p.Id,x=>{ if(on) Wanted(x,id); else Refused(x,id); var m=x.Find(id); if(m!=null) m.Enabled=on; });
                if(on) { var m=Store.Profile(p.Id).Find(id); if(m!=null && Store.Library(id,m.Version)==null) Get(id,m.Version,stop,m.InstallKind); Needs(p.Id,stop,new[]{id}); }
                Place(p.Id,stop);
            });
        }
        /// Out of this profile, with what was only there for it. Its changed settings stay in the profile's stash.
        internal Task Remove(string id) {
            var p=Active ?? throw new InvalidOperationException("Choose a profile first.");
            var mod=p.Find(id) ?? throw new ArgumentException("That mod is not in this profile.");
            return Run("Removing "+mod.Name,id,stop=>{
                var with=new List<string>();
                Store.Change(p.Id,x=>{ Refused(x,id); x.Mods.RemoveAll(m=>m.Id==id); with=Unneeded(x); });
                Place(p.Id,stop); Tell(mod.Name+" was removed from "+p.Name+"."+(with.Count>0 ? " "+These(with)+(with.Count==1 ? " went with it: it" : " went with it: they")+" only came for mods that are gone." : ""));
            });
        }
        /// Gets what the profile lacks: files gone from this PC and mods its mods need.
        internal Task Repair() { return Repair(false); }
        Task Repair(bool viseOnly) {
            var p=Active ?? throw new InvalidOperationException("Choose a profile first.");
            return Run("Repairing "+p.Name,null,stop=>{
                if(Catalog.All.Count==0) Catalog.Refresh(true);
                // VISE has one place it works from, whatever was chosen for it before.
                if(Store.WrongVise(p)) p=Store.Change(p.Id,x=>x.Find(ModLayout.Vise).InstallKind=null);
                foreach(var mod in Store.Make(p).Absent.Where(x=>!viseOnly || x.Id==ModLayout.Vise).OrderBy(x=>x.Id==ModLayout.Vise?0:1)) Get(mod.Id,mod.Version,stop,mod.InstallKind);
                if(!viseOnly) Needs(p.Id,stop);
                Place(p.Id,stop); Tell(viseOnly ? "VISE was put right in "+p.Name+". Mods that need it work again." : p.Name+" is ready.");
            });
        }

        readonly HashSet<string> mended=new HashSet<string>(StringComparer.Ordinal);
        /// Repairs by itself a profile whose VISE is not VISE (1.3.62 installed its Manager): every
        /// script and plugin mod is dead with it. Once for each profile while Liveleek is open, so
        /// that one without a connection is not asked for again and again. Nothing else is installed or
        /// turned on: the player pressed nothing. Null: nothing to do.
        internal Task Mend() {
            if(!settings().ModsEnabled || Busy) return null;
            var p=Active; if(!Store.WrongVise(p)) return null;
            lock(gate) if(!mended.Add(p.Id)) return null;
            return Repair(true);
        }

        // ---- Share codes ----------------------------------------------------------------------

        internal string Share() {
            var p=Active ?? throw new InvalidOperationException("Choose a profile first.");
            if(p.Mods.Count==0) throw new InvalidOperationException("This profile has no mods to share yet.");
            var shared=new SharedProfile { Name=p.Name, ViseCoexist=p.ViseCoexist };
            foreach(var mod in p.Mods) {
                var have=Store.Library(mod.Id,mod.Version) ?? throw new InvalidOperationException(mod.Name+"'s files are not on this PC. Repair the profile first.");
                shared.Mods.Add(new SharedMod { Id=mod.Id, Version=mod.Version, Enabled=mod.Enabled, Assets=have.Assets, Kind=mod.InstallKind, Auto=mod.Auto, NotNeeded=mod.NotNeeded??new List<string>() });
            }
            string text=ModCode.Write(shared); lock(gate) { shareName=p.Name; return shareText=text; }
        }
        /// The name to offer for the file of the code that is shown.
        internal string ShareFile() {
            string name; lock(gate) name=shareText==null ? throw new InvalidOperationException("Make a share code first.") : shareName;
            name=String.Join("_",name.Split(Path.GetInvalidFileNameChars())).Trim(' ','.'); return (ModPaths.Safe(name) ? name : "mods")+ModCode.Extension;
        }
        internal void SaveShare(string file) {
            string text; lock(gate) text=shareText ?? throw new InvalidOperationException("Make a share code first.");
            Liveleek.Install.Write(file,text); Tell("Saved as "+Path.GetFileName(file)+".");
        }
        internal void ReadCode(string text) { var read=ModCode.Read(text); lock(gate) code=read; }
        internal void OpenCode(string file) { ReadCode(ModCode.ReadFile(file)); }
        /// Whether the profile keeps its own version of a mod over the code's: the same, a newer one, or one
        /// whose order cannot be told. A code never takes a version back.
        bool Keeps(ProfileMod mine,SharedMod want) {
            return mine!=null && (mine.Version==want.Version || Catalog.Find(want.Id)?.Branch!=null || !Ordered(mine.Version) || !Ordered(want.Version) || Compare(want.Version,mine.Version)<=0);
        }
        /// Whether a version's name says which is the later: "v0.9.7" and "v2" do, "main" and a commit's id do not.
        static bool Ordered(string version) { return Regex.IsMatch(version??"",@"\d+(?:\.\d+)+|^v?\d{1,6}\z",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant); }
        /// Why a code does not bring this mod, whatever install type it names: its recipe says "by hand only", and
        /// only the player's own choice of a type (`mine`) goes past that.
        string Barred(string id,ProfileMod mine) { string why=Catalog.Recipe(id)?.Blocked; return String.IsNullOrEmpty(why) || !String.IsNullOrEmpty(mine?.InstallKind) ? null : why; }
        /// Installs the code that was looked into: as a new profile, or (`here`) into the chosen one, where
        /// nothing is removed, no version goes back and the player's own choices stay.
        internal Task UseCode(bool here=false) {
            SharedProfile shared; lock(gate) shared=code; if(shared==null) throw new InvalidOperationException("Paste a code first.");
            var into=here ? Active ?? throw new InvalidOperationException("Choose a profile first.") : null;
            return Run("Installing "+shared.Name,null,stop=>{
                if(Catalog.All.Count==0) Catalog.Refresh(true);
                lock(gate) code=null; // the page shows the progress in its place, with Stop
                var p=into ?? Store.Create(shared.Name); var problems=new List<string>(); var gone=new List<SharedMod>(); var done=new List<string>(); int updated=0; var kept=new List<string>();
                if(!here && shared.ViseCoexist!=null) Store.Change(p.Id,x=>x.ViseCoexist=shared.ViseCoexist);
                fromCode=true;
                try {
                    foreach(var want in shared.Mods) {
                        stop.ThrowIfCancellationRequested();
                        var mod=Catalog.Find(want.Id); var mine=Store.Profile(p.Id).Find(want.Id);
                        if(Keeps(mine,want)) { if(mine.Version!=want.Version) kept.Add(mine.Name+" stays at "+mine.Version+"."); continue; }
                        try {
                            if(mod==null) throw new InvalidDataException(want.Id+" is no longer listed on PortWatch, so it was left out.");
                            if(Barred(want.Id,mine) is string why) throw new InvalidDataException(mod.Name+" was left out. "+why);
                            lock(gate) jobMod=mod.Id;
                            Progress("Looking up "+mod.Name,-1);
                            var release=Catalog.Exact(mod,want.Version,want.Assets);
                            // The hashes are the code's, wherever the addresses came from.
                            var pinned=new ModRelease { Tag=release.Tag, Assets=want.Assets.Select(x=>new ModAsset { Name=x.Name, Sha256=x.Sha256,
                                Url=(release.Assets.FirstOrDefault(a=>a.Name==x.Name) ?? throw new ModGone(mod.Name+" "+want.Version+" no longer has "+x.Name+".")).Url }).ToList() };
                            var settled=Settled(want.Id,want.Version,mine==null ? want.Kind : mine.InstallKind,Store.Profiles().Where(x=>x.Id!=p.Id));
                            var got=Store.Fetch(mod,pinned,Catalog.Recipe(mod.Id),true,Progress,stop,settled.Kind,null,settled.Noted ?? mine?.InstallKind);
                            if(settled.Who.Count>0) kept.Add(Stays(mod.Name,settled.Who));
                            Store.Change(p.Id,x=>Add(x,got,want)); done.Add(got.Id); if(mine!=null) updated++;
                        } catch(ModGone) { gone.Add(want); problems.Add(mod.Name+" "+want.Version+" is no longer offered by its author, so it was left out. My mods offers the newest instead.");
                        } catch(Exception e) when(ModCatalog.Ordinary(e) && !(e is OperationCanceledException)) { problems.Add(e.Message); }
                    }
                    lock(gate) { lostProfile=p.Id; lost=gone; }
                    try { Needs(p.Id,stop,done); } catch(InvalidDataException e) { problems.Add(e.Message); }
                } catch(OperationCanceledException) {
                    // The code comes back, to go on with: in the profile that was begun, or without one nothing came into.
                    int there=Store.Profile(p.Id).Mods.Count(x=>shared.Mods.Any(m=>m.Id==x.Id));
                    if(there<shared.Mods.Count) lock(gate) code??=shared;
                    if(!here && there==0) { try { Directory.Delete(Store.ProfileFolder(p.Id),true); } catch(IOException) { } catch(UnauthorizedAccessException) { } }
                    else { if(!here) Activate(p.Id); halted="Stopped. "+(here ? "" : "The new profile ")+p.Name+" has "+there+" of the code's "+shared.Mods.Count+" mods."+(there<shared.Mods.Count ? " \"Add to this profile\" goes on with the others." : ""); }
                    throw;
                } finally { fromCode=false; }
                if(!here) Activate(p.Id); Place(p.Id,stop);
                string told=!here ? p.Name+" is installed and chosen." : done.Count==0 ? "Nothing was added to "+p.Name+"." :
                    String.Join(" and ",new[]{ done.Count-updated==1 ? "1 mod was added" : (done.Count-updated)+" mods were added", updated==0 ? null : updated==1 ? "1 was updated" : updated+" were updated" }.Where(x=>x!=null))+" in "+p.Name+".";
                Tell(String.Join(" ",new[]{told}.Concat(kept).Concat(problems)),problems.Count>0);
            });
        }
        void Add(ModProfile p,LibraryMod got,SharedMod want) {
            var mine=p.Find(got.Id);
            if(mine!=null) { Put(p,got,mine.Auto,Laid(got,mine.InstallKind)); return; }
            Put(p,got,want.Auto,Laid(got,want.Kind)); mine=p.Find(got.Id); mine.Enabled=want.Enabled; if(want.NotNeeded.Count>0) mine.NotNeeded=want.NotNeeded.ToList();
        }
        SharedMod Lost(string id) { lock(gate) return lostProfile==Active?.Id && lost.FirstOrDefault(x=>x.Id==id) is SharedMod want ? want : throw new InvalidOperationException("That mod is not waiting for an answer any more."); }
        /// The player takes the newest version of a mod whose own version a code named and nobody offers now.
        internal Task TakeNewest(string id) {
            var want=Lost(id); var p=Active;
            return Run("Installing "+NameOf(id),id,stop=>{
                fromCode=true;
                try {
                    var got=Get(id,null,stop,p.Find(id)==null ? want.Kind : p.Find(id).InstallKind,p.Id); Store.Change(p.Id,x=>Add(x,got,want)); lock(gate) lost=lost.Where(x=>x!=want).ToList();
                    Needs(p.Id,stop,new[]{id}); Tell(got.Name+" "+got.Version+" was installed in place of "+want.Version+".");
                } finally { fromCode=false; }
                Place(p.Id,stop);
            });
        }
        internal void LeaveOut(string id) { var want=Lost(id); lock(gate) lost=lost.Where(x=>x!=want).ToList(); }

        /// What is in the code, beside the chosen profile, before anything is installed.
        object CodeView(ModProfile p,List<ModProfile> profiles) {
            SharedProfile shared; lock(gate) shared=code; if(shared==null) return null;
            // Without a list nothing can be said of the mods, least of all that they are no longer on it.
            if(Catalog.All.Count==0) return new { name=shared.Name, unread=true };
            Func<SharedMod,Held> held=x=>{ var h=Look(x.Id,x.Version,x.Kind); h.On=x.Enabled; h.NotNeeded=x.NotNeeded; return h; };
            // As a new profile, and with the chosen one: what comes along, what is in the way, what is to download.
            Func<bool,object> way=here=>{
                var all=here ? Hold(p) : new List<Held>(); var added=new List<Held>();
                foreach(var want in shared.Mods.Where(x=>Catalog.Find(x.Id)!=null && Barred(x.Id,here ? p.Find(x.Id) : null)==null && !(here && Keeps(p.Find(x.Id),x)))) {
                    var h=held(want); var mine=all.FirstOrDefault(x=>x.Id==h.Id); if(mine!=null) { h.On=mine.On; h.NotNeeded=mine.NotNeeded; all.Remove(mine); } all.Add(h); added.Add(h);
                }
                var also=Along(added,all); long bytes=0; int unknown=0;
                foreach(var h in added) {
                    var want=shared.Mods.First(x=>x.Id==h.Id); if(h.Lib!=null) continue; // here already
                    var sizes=Catalog.CachedReleases(Catalog.Find(h.Id))?.FirstOrDefault(r=>r.Tag==h.Version)?.Assets;
                    long size=0; foreach(var a in want.Assets) { long one=sizes?.FirstOrDefault(s=>s.Name==a.Name)?.Size ?? 0; if(one<=0) { size=0; break; } size+=one; }
                    if(size>0) bytes+=size; else unknown++;
                }
                foreach(var a in also.Where(a=>!a.Was && a.Mod.Lib==null)) unknown++;
                string load=bytes==0 && unknown==0 ? "Nothing to download." : (bytes>0 ? ModStore.Size(bytes)+" to download"+(unknown>0 ? ", and " : "") : "")+(unknown==0 ? "" : unknown==1 ? "1 mod whose size is not known" : unknown+" mods whose size is not known")+(bytes>0 ? "." : " to download.");
                var said=Conflicts(all).Where(c=>!here || added.Contains(c.By) || added.Contains(c.Other) || also.Any(a=>a.Mod==c.By || a.Mod==c.Other)).Select(c=>c.By.Name+"'s author says: “"+c.Words+"” "+c.Other.Name+" would be on too.").ToList();
                foreach(var h in added) said.AddRange(Warns(h,all).Where(w=>w.Kind!="conflict").Select(w=>h.Name+": "+w.Text));
                return new { mods=added.Count, updates=here ? added.Count(h=>p.Find(h.Id)!=null) : 0, also=also.Select(a=>new { id=a.Mod.Id, name=a.Mod.Name, was=a.Was }).ToArray(), download=load, warnings=said.Distinct().Take(20).ToArray() };
            };
            return new { name=shared.Name, profile=p?.Name, standalone=shared.ViseCoexist=="standalone", fresh=way(false), here=p==null ? null : way(true),
                mods=shared.Mods.Select(x=>{
                    var c=Catalog.Find(x.Id); var mine=p?.Find(x.Id); string state=mine==null ? "new" : mine.Version==x.Version ? "same" : Keeps(mine,x) ? "stays" : "update";
                    var lib=mine==null ? null : Store.Library(mine.Id,mine.Version); string blocked=c==null ? null : Barred(x.Id,null);
                    if(blocked!=null && (state=="new" || state=="update" && Barred(x.Id,mine)!=null)) state="barred";
                    return new { id=x.Id, name=c==null?x.Id:c.Name, by=c==null?"":c.Repo.Split('/')[0], version=x.Version, on=x.Enabled, listed=c!=null, auto=x.Auto, kind=x.Kind==null ? null : ModInstallKind.LabelOf(x.Kind), notNeeded=x.NotNeeded.Select(n=>n==ModNeeds.ViceHook ? "ViceHook" : NameOf(n)).ToArray(),
                        have=mine?.Version, state, blocked, asIn=blocked!=null ? new List<string>() : Settled(x.Id,x.Version,mine!=null && state=="update" ? mine.InstallKind : x.Kind,profiles).Who,
                        // A program the profile has already goes on starting as it does.
                        starts=mine!=null && lib?.InstallKind==ModInstallKind.Companion ? ModStore.CompanionModeOf(mine,lib) : null };
                }).ToArray() };
        }

        // ---- Looking --------------------------------------------------------------------------

        /// Reads the list again when it is old, off the page's thread. Also looks up the newest
        /// version of installed mods PortWatch gives none for.
        internal void Refresh(bool force) {
            lock(gate) { if(refreshing || (!force && DateTime.UtcNow-Catalog.Read<TimeSpan.FromMinutes(10))) return; refreshing=true; refreshProblem=null; }
            Task.Run(()=>{
                string problem=null;
                try {
                    Catalog.Refresh(force);
                    // Read here, so that the page does not wait for it.
                    foreach(string id in Store.Profiles().SelectMany(x=>x.Mods).Select(x=>x.Id).Distinct()) Catalog.Said(id);
                    foreach(string id in Store.Profiles().SelectMany(x=>x.Mods).Select(x=>x.Id).Distinct()) {
                        var mod=Catalog.Find(id); if(mod==null || mod.Latest.Length>0) continue;
                        try { var newest=Newest(mod,Catalog.Releases(mod)); if(newest!=null) mod.Latest=newest.Tag; } catch(Exception e) when(ModCatalog.Ordinary(e)) { }
                    }
                } catch(Exception e) when(ModCatalog.Ordinary(e)) { problem="PortWatch could not be reached. "+(Catalog.All.Count>3?"This is the list from "+Catalog.Read.ToLocalTime().ToString("d MMM HH:mm")+".":e.Message); }
                // Asked again in a minute after a failure, not on every look.
                lock(gate) { refreshing=false; refreshProblem=problem; }
            });
        }
        internal void Look(string text,string kind,string order,bool all,int count) {
            lock(gate) { search=(text??"").Trim(); if(search.Length>80) search=search.Substring(0,80); category=kind??"all"; sort=order??"popular"; everyBuild=all; limit=Math.Clamp(count,24,2000); }
        }
        internal void Open(string id) {
            var mod=Catalog.Find(id); bool mine=Active?.Find(id)!=null;
            lock(gate) { if(mine) { pendingKind.Remove(id); pendingNot.Remove(id); } open=id; openProblem=null; openReadme=mod==null || mod.Body.Length==0 ? null : mod.Body; openReleases=null; openLoading=mod!=null; configs=null; configPlace=configText=configProblem=null; }
            if(mod==null) return;
            Task.Run(()=>{
                string problem=null, readme=mod.Body; List<ModRelease> releases=null;
                try { releases=Catalog.Releases(mod); } catch(Exception e) when(ModCatalog.Ordinary(e)) { problem=e.Message; }
                try { readme=Catalog.Readme(mod); } catch(Exception e) when(ModCatalog.Ordinary(e)) { }
                lock(gate) if(open==id) { openLoading=false; openProblem=problem; openReleases=releases; openReadme=readme; }
            });
        }
        internal void Close() { lock(gate) { open=null; code=null; shareText=null; configs=null; configPlace=configText=configProblem=null; } }
        internal void Stop() { lock(gate) jobStop?.Cancel(); }

        internal static bool FitsHere(CatalogMod mod) { return mod.Forge=="reshade" || mod.Branch!=null || mod.Id==ModLayout.Vise || mod.WorksOn("cnf") || mod.WorksOn("vodka"); }
        static object[] Reports(CatalogMod mod) {
            return mod.Works.Where(x=>x.Build=="cnf" || x.Build=="vodka").OrderBy(x=>x.Build).Select(x=>(object)new { name=x.Name, yes=x.Yes, of=x.Reports }).ToArray();
        }
        /// Of an installed mod its files say what it is, not its description.
        static ModClassification As(ModClassification read,LibraryMod have) {
            return have==null ? read : new ModClassification { Kind=ModStore.KindOf(have), Reason="This is how its files are installed.", CompanionMode=read.CompanionMode };
        }
        static object InstallerView(LibraryMod lib,string live) {
            if(lib==null || lib.InstallKind!=ModInstallKind.Installer || String.IsNullOrEmpty(lib.InstallerFile)) return null;
            return new { file=Path.GetFileName(lib.InstallerFile), sha256=lib.Assets.FirstOrDefault()?.Sha256 ?? "", said=Checked(lib), liveDir=live };
        }
        object Card(CatalogMod mod,ModProfile p) {
            var have=p==null ? null : p.Find(mod.Id); var recipe=Catalog.Recipe(mod.Id);
            var cls=As(ModClassifier.Classify(mod,recipe,Catalog.CachedReleases(mod)),have==null ? null : Store.Library(have.Id,have.Version));
            return new { id=mod.Id, name=mod.Name, by=mod.Repo.Split('/')[0], about=mod.Description.Length>0?mod.Description:mod.Lead, category=mod.Category, likes=mod.Likes, latest=mod.Latest, date=mod.LatestAt,
                picture=mod.Image.Length>0||mod.Avatar.Length>0, icon=mod.Icon.Length>0, works=Reports(mod), fits=FitsHere(mod), blocked=recipe==null?null:recipe.Blocked,
                kind=cls.Kind, kindBadge=cls.Badge, kindReason=cls.Reason, installable=cls.Installable,
                version=have==null?null:have.Version, on=have!=null && have.Enabled, update=have==null?null:UpdateFor(mod,have.Version) };
        }
        /// The picture of a mod, or its author's, as a data: address; null while it is on its way or without one.
        /// "icon:" before the id asks for its icon, "shot:N:" for its screenshot N. No id holds a colon.
        internal string Picture(string id,bool large) {
            string[] part=(id??"").Split(':'); int n=0;
            var mod=Catalog.Find(part.Last()); if(mod==null) return null;
            if(part.Length==2 && part[0]=="icon") return Catalog.Picture(mod.Icon,96,96,out _);
            if(part.Length==3 && part[0]=="shot") return Int32.TryParse(part[1],out n) && n>=0 && n<mod.Shots.Count ? Catalog.Picture(mod.Shots[n],800,450,out _,true) : null;
            if(part.Length!=1) return null;
            int w=large?960:384, h=large?400:160;
            return Catalog.Picture(mod.Image,w,h,out bool none) ?? (none || mod.Image.Length==0 ? Catalog.Picture(mod.Avatar,160,160,out _) : null);
        }

        /// What the profile comes to, worked out again only when it changed: the page asks every moment,
        /// on the window's thread. Null while the worker changes it.
        ModStore.Plan PlanOf(ModProfile p) {
            if(p==null) return null;
            string key=p.Id+"|"+p.ViseCoexist+"|"+String.Join(",",p.Mods.Select(x=>x.Id+x.Version+x.Enabled+x.InstallKind+x.CompanionMode+x.CompanionChosen+x.CloseCompanionWithGame));
            bool stale; lock(gate) stale=planKey!=key && !busy;
            if(stale) { var made=Store.Make(p); lock(gate) { plan=made; planKey=key; } }
            lock(gate) return planKey==key ? plan : null;
        }
        /// How VISE and a mod with its own ViceHook get along here, and how their menus open.
        string CoexistNote(ModStore.Plan now) {
            if(now==null || !now.HasViseAndViceHook) return null;
            bool one=now.OneMenu && !(settings().Advanced.TryGetValue("LARP_UNIFIED_MOD_MENU",out string set) && new[]{ "0","off","false","no" }.Contains((set??"").Trim().ToLowerInvariant()));
            return (now.ViseCoexistMode=="bridge" ? now.HookMod+" runs through VISE's own ViceHook." : now.HookMod+" runs on its own ViceHook. VISE's is off, and VISE's menu stays.")+
                (one ? " F4 opens one window with two tabs, Kerosene and VISE. LB / RB or Ctrl+Tab switches between them, and F4 closes it. Insert does not open VISE's menu by itself while both are on." : "");
        }
        internal object View() {
            var s=settings(); var profiles=Store.Profiles(out bool whole); var p=profiles.FirstOrDefault(x=>x.Id==s.ModProfile);
            var now=PlanOf(p); var checks=CheckOf(p,now); var asks=checks?.Asks ?? new List<(Held By,Want What)>();
            string text, kind, order, showing; bool every; int most;
            lock(gate) { text=search; kind=category; order=sort; every=everyBuild; most=limit; showing=open; }
            var all=Catalog.All; var fitting=every ? all : all.Where(FitsHere).ToList();
            var words=text.Split(' ',StringSplitOptions.RemoveEmptyEntries);
            var found=fitting.Where(x=>(kind=="all" || x.Category==kind || x.Also.Contains(kind)) &&
                words.All(w=>(x.Name+" "+x.Id+" "+x.Repo+" "+x.Description+" "+String.Join(" ",x.Topics)).Contains(w,StringComparison.OrdinalIgnoreCase)));
            switch(order) {
                case "new": found=found.OrderByDescending(x=>x.Listed,StringComparer.Ordinal); break;
                case "updated": found=found.OrderByDescending(x=>DateTimeOffset.TryParse(x.LatestAt,System.Globalization.CultureInfo.InvariantCulture,System.Globalization.DateTimeStyles.None,out var at)?at:DateTimeOffset.MinValue); break;
                case "name": found=found.OrderBy(x=>x.Name,StringComparer.CurrentCultureIgnoreCase); break;
                case "trending": found=found.OrderByDescending(x=>x.Trending).ThenByDescending(x=>x.Likes); break;
                default: found=found.OrderByDescending(x=>x.Likes).ThenByDescending(x=>x.Trending); break;
            }
            var results=found.ToList();
            object detail=showing==null ? null : Detail(showing,p);
            string scriptsOff=null; var health=p==null || running() ? new Dictionary<string,ModHealth>() : Store.Health(p,out scriptsOff);
            object looked=CodeView(p,profiles);
            var problems=p==null ? new List<(string File,string Mod,string Problem)>() : Store.LoadProblems(p.Id);
            lock(gate) return new {
                enabled=s.ModsEnabled, profile=p==null?null:p.Id, unread=!whole,
                profiles=profiles.Select(x=>new { id=x.Id, name=x.Name, count=x.Mods.Count, on=x.Mods.Count(m=>m.Enabled) }).ToArray(),
                installed=p==null ? new object[0] : p.Mods.Select(m=>{ var c=Catalog.Find(m.Id); var lib=Store.Library(m.Id,m.Version); string kindNow=lib!=null ? ModStore.KindOf(lib) : m.InstallKind ?? ModInstallKind.Mods; return (object)new { id=m.Id, name=m.Name, version=m.Version, on=m.Enabled, auto=m.Auto, previous=m.Previous, update=UpdateFor(c,m.Version),
                    listed=c!=null, neededBy=checks!=null && checks.NeededBy.TryGetValue(m.Id,out var by) ? by : new List<string>(),
                    warnings=checks!=null && checks.Warns.TryGetValue(m.Id,out var warns) ? warns.Select(w=>WarnView(w,checks.All)).ToArray() : new object[0], about=c==null?"":c.Description, picture=c!=null && (c.Image.Length>0||c.Avatar.Length>0), absent=now!=null && now.Absent.Any(a=>a.Id==m.Id),
                    installKind=kindNow, kindBadge=ModInstallKind.BadgeOf(kindNow),
                    toolReady=m.Enabled && lib!=null && lib.InstallKind==ModInstallKind.Companion && !String.IsNullOrEmpty(lib.ToolExe),
                    installer=m.Enabled ? InstallerView(lib,Store.Live(p.Id)) : null,
                    companionMode=lib==null ? "manual" : ModStore.CompanionModeOf(m,lib),
                    problem=problems.Where(x=>x.Mod==m.Id).Select(x=>x.File+": "+x.Problem).FirstOrDefault(),
                    health=health.TryGetValue(m.Id,out var ran) ? new { state=ran.State, why=ran.Why } : null }; }).ToArray(),
                missing=now==null ? new object[0] : now.Missing.Select(x=>(object)new { id=x.Key, name=NameOf(x.Key), by=x.Value }).ToArray(),
                // By their authors' words: these can be left out.
                asks=asks.Take(20).Select(x=>(object)new { by=x.By.Id, byName=x.By.Name, need=WantView(x.What) }).ToArray(),
                lost=p==null || lostProfile!=p.Id ? new object[0] : lost.Select(x=>(object)new { id=x.Id, name=NameOf(x.Id), version=x.Version }).ToArray(),
                clashes=now==null ? new object[0] : now.Clashes.Take(20).Select(x=>(object)new { file=x.Place, used=x.Used, other=x.Other }).ToArray(),
                viseCoexist=now==null || !now.HasViseAndViceHook ? null : now.ViseCoexistMode,
                viseHook=now==null || !now.HasViseAndViceHook ? null : now.HookMod, coexistNote=CoexistNote(now), scriptsOff,
                handoff=HandoffOf(p,now),
                categories=fitting.GroupBy(x=>x.Category).OrderByDescending(x=>x.Count()).Select(x=>new { id=x.Key, count=x.Count() }).ToArray(),
                query=new { text, category=kind, sort=order, all=every }, total=fitting.Count, matches=results.Count,
                cards=results.Take(most).Select(x=>Card(x,p)).ToArray(),
                refreshing, listProblem=refreshProblem, read=Catalog.Read==default?null:Catalog.Read.ToString("o"),
                job=busy ? new { text=jobText, percent=jobPercent, mod=jobMod } : null,
                say=said==null ? null : new { text=said, failed, number=saidNumber },
                detail, share=shareText,
                code=looked
            };
        }
        internal object ActiveHandoff(ModProfile p) { return HandoffOf(p,PlanOf(p)); }
        object HandoffOf(ModProfile p,ModStore.Plan now) {
            if(p==null || now==null) return null;
            var h=now.Companions.FirstOrDefault(x=>x.Mode=="handoff" && !ModClassifier.IsCoop(x.Id,x.Name));
            if(h==null) return null;
            int others=p.Mods.Count(m=>m.Enabled && m.Id!=h.Id && Store.Library(m.Id,m.Version)?.InstallKind!=ModInstallKind.Companion);
            return new { id=h.Id, name=h.Name, otherMods=others };
        }
        object Detail(string id,ModProfile p) {
            var mod=Catalog.Find(id); var have=p==null ? null : p.Find(id); var got=have==null ? null : Store.Library(id,have.Version);
            bool loading; string problem, readme, picked=null; List<ModRelease> releases;
            lock(gate) { loading=openLoading; problem=openProblem; readme=openReadme; releases=openReleases; pendingKind.TryGetValue(id,out picked); }
            var cls=mod==null ? new ModClassification() : ModClassifier.Classify(mod,Catalog.Recipe(id),releases,readme);
            string laidKind=got==null ? null : ModStore.LaidAs(got,have.InstallKind);
            if(laidKind==ModInstallKind.Auto) cls=As(cls,got);
            string selectedKind=picked ?? have?.InstallKind ?? ModInstallKind.Auto;
            var needs=Needing(id,p,cls.Kind);
            string compMode=got==null ? cls.CompanionMode : ModStore.CompanionModeOf(have,got);
            return new {
                card=mod!=null ? Card(mod,p) : new { id, name=have==null?id:have.Name, by="", about="No longer listed on PortWatch.", category="", version=have?.Version, on=have!=null && have.Enabled, works=new object[0], fits=true, kind=got==null ? ModInstallKind.Mods : ModStore.KindOf(got), kindBadge=ModInstallKind.BadgeOf(got==null ? null : ModStore.KindOf(got)), kindReason="", installable=true },
                lead=mod==null || mod.Lead==mod.Description ? "" : mod.Lead, shots=mod==null ? 0 : mod.Shots.Count, owner=mod!=null && mod.OwnerVerified, licence=mod?.Licence, stars=mod?.Stars, archived=mod!=null && mod.Archived, page=mod?.Page, loading, problem, readme, profile=p?.Name, previous=have?.Previous, auto=have!=null && have.Auto,
                classify=new { kind=cls.Kind, label=cls.Label, badge=cls.Badge, reason=cls.Reason, installable=cls.Installable, companionMode=cls.CompanionMode },
                selectedKind, laidKind,
                kindOptions=ModInstallKind.All.Select(x=>new { id=x.Id, label=x.Label, hint=x.Hint }).ToArray(),
                tool=got!=null && have.Enabled && got.InstallKind==ModInstallKind.Companion && !String.IsNullOrEmpty(got.ToolExe)
                    ? new { file=Path.GetFileName(got.ToolExe), mode=compMode, close=have!=null && have.CloseCompanionWithGame } : null,
                installer=got!=null && have.Enabled ? InstallerView(got,Store.Live(p.Id)) : null,
                config=have==null ? null : ConfigView(id,p),
                needs=needs.Needs, maybe=needs.Maybe, also=needs.Also, warnings=needs.Warnings, files=got==null ? 0 : got.Files.Count, left=got==null ? new List<string>() : got.LeftOut.Take(8).ToList(),
                sha=got==null ? new object[0] : got.Assets.Select(x=>(object)new { name=x.Name, sha256=x.Sha256, size=ModStore.Size(x.Size), compared=x.Compared==true }).ToArray(),
                releases=releases==null ? null : releases.Take(30).Select(x=>new { tag=x.Tag, at=x.At, pre=x.Pre, notes=x.Notes.Length>6000?x.Notes.Substring(0,6000)+"…":x.Notes, size=x.Assets.Sum(a=>a.Size)>0?ModStore.Size(x.Assets.Max(a=>a.Size)):"" }).ToArray()
            };
        }
    }
}
