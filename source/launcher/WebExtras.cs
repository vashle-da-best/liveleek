using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace Liveleek {
    /// Stands in the hidden page for a list the web page draws itself from the catalog: the Game
    /// tab (settings.ini) and the Advanced tab (LARP_ variables). WebBridge.DescribeWeb sends its
    /// values; the 400 rows travel once (WebCatalogRows), not with every state.
    internal sealed class WebCatalog : Panel {
        internal readonly bool Advanced;
        internal WebCatalog(bool advanced) { Advanced=advanced; }
    }

    // What the web window gained in 1.3.58 beside the pages: the catalog lists, the tour's
    // memory and the search for other builds' saves.
    internal sealed partial class Launcher {
        UiState ui=new UiState();
        bool firstRun;
        Action<string> webPush;
        internal UiState Ui { get { return ui; } }

        internal void StartWeb(UiState state,bool first,Action<string> push,bool later=false) { ui=state ?? new UiState(); firstRun=first; webPush=push; if(first) ui.NewsSeen=BuildIdentity.Version; AdviceRecall(); if(!later) WebOpened(); }
        /// The start's own work. The web window has it wait for the page's first word: a run's crash is
        /// offered once, and a window that never comes up must not use that up.
        internal void WebOpened() { System.Threading.Tasks.Task.Run(()=>{ AtStart(); FullSetup.Tidy(); }); }
        /// A state the page did not ask for (a search finished).
        void Push() {
            if(webPush==null || IsDisposed) return;
            try { webPush(JsonSerializer.Serialize(new { kind="push", state=WebSnapshot() })); }
            catch(ObjectDisposedException) { } catch(InvalidOperationException) { }
        }

        // ---- the tour ------------------------------------------------------------------------

        /// Shown once to everyone: on the first launch, and on the first start after the update
        /// that brought it (no liveleek-ui.json yet, or an older tour number in it).
        object WebTour() { return new { due=ui.TourDue, first=firstRun, number=UiState.TourNow }; }
        void WebTourDone() {
            if(!ui.TourDue) return;
            ui.Tour=UiState.TourNow;
            ui.Save(install);
        }

        // ---- the Game and Advanced lists -------------------------------------------------------

        static readonly Regex PlainValue=new Regex(@"^[A-Za-z0-9_.:+-]{1,24}$");
        /// Liveleek's own starting values for the runtime's variables: what "changed" is told from.
        static readonly Dictionary<string,string> AdvancedDefaults=new Profile().Advanced;

        static readonly Regex VariableName=new Regex(@"^LARP_[A-Z0-9_]+$");
        /// Variables the profile holds (or every new profile starts with) that this version's
        /// catalog does not list. They reach the game all the same (Install.StartInfo), so the
        /// Advanced list shows them: up to 1.3.57 they could not be seen or cleared there.
        List<Field> UnlistedVariables() {
            var listed=new HashSet<string>(install.EnvFields.Select(f=>f.Key),StringComparer.OrdinalIgnoreCase);
            return profile.Advanced.Keys.Concat(AdvancedDefaults.Keys).Where(k=>VariableName.IsMatch(k) && !listed.Contains(k) && !install.Managed(k))
                .Distinct(StringComparer.OrdinalIgnoreCase).OrderBy(k=>k,StringComparer.Ordinal)
                .Select(k=>new Field { Group="In your profile, not in the catalog", Key=k, Label=k, Values="",
                    Description=AdvancedDefaults.ContainsKey(k) ? "Liveleek sets this for every new profile. It is passed to the game as it is; this version's catalog has no description for it."
                        : "Not in this version's catalog. It is passed to the game as it is." }).ToList();
        }
        object WebCatalogRows(bool advanced) {
            var fields=advanced ? install.EnvFields.Where(f=>f.Key!=NameKey || RuntimeReadsName(install)!=false).Concat(UnlistedVariables()).ToList() : install.GameFields;
            var quick=new HashSet<string>(Quick.All.Select(q=>q.Key),StringComparer.OrdinalIgnoreCase);
            return new {
                kind="catalog", mode=advanced?"advanced":"game",
                elsewhere=Elsewhere.Select(f=>new { label=f.Label, about=f.Description, words=f.Key, page=f.Group }).ToArray(),
                rows=fields.Select(f=>new {
                    group=advanced ? f.Group : Char.ToUpperInvariant(f.Group[0])+f.Group.Substring(1),
                    key=f.Key, label=f.Label, about=f.Description,
                    // The catalog's value column is prose for many variables; only plain words
                    // are offered as suggestions, and the text itself is shown as it is.
                    accepts=advanced ? f.Values : null,
                    choices=advanced ? f.Choices.Select(c=>c.Trim()).Where(c=>PlainValue.IsMatch(c)).ToArray() : f.Choices.Select(c=>c.Trim()).ToArray(),
                    env=advanced ? null : f.Env,
                    locked=advanced && install.Managed(f.Key) ? "Set by a launch setting" : null,
                    quick=advanced && quick.Contains(f.Key) ? Quick.All.First(q=>String.Equals(q.Key,f.Key,StringComparison.OrdinalIgnoreCase)).Tab : null
                }).ToArray(),
                defaults=advanced ? AdvancedDefaults : new Dictionary<string,string>()
            };
        }
        /// The values a list shows now. Game: the title's settings.ini, and which rows a launch
        /// setting or an Advanced variable decides instead.
        object WebCatalogValues(bool advanced) {
            if(advanced) return new { mode="advanced", values=profile.Advanced.Where(v=>VariableName.IsMatch(v.Key)).ToDictionary(v=>v.Key,v=>v.Value), locked=new Dictionary<string,string>(), note=(string)null };
            Dictionary<string,string> values;
            string note=null;
            try { values=Install.ReadIni(install.SettingsFile(profile)); }
            catch(IOException) { values=new Dictionary<string,string>(); } catch(UnauthorizedAccessException) { values=new Dictionary<string,string>(); }
              catch(System.Xml.XmlException) { values=new Dictionary<string,string>(); }
            if(install.GameExe(profile).Length==0) note="Choose the game folder in Game files first: these are saved in the game's own settings file.";
            else if(Running) note="Close the game before changing these: it saves its own settings when it closes.";
            // Under each row's own spelling of its key (the file's may differ in case).
            var shown=install.GameFields.Where(f=>values.ContainsKey(f.Key)).GroupBy(f=>f.Key).ToDictionary(g=>g.Key,g=>values[g.Key]);
            return new {
                mode="game", values=shown, note,
                // Each with what decides it instead, so that the row sends nobody to the wrong tab.
                locked=install.GameFields.Where(f=>install.Managed(f.Env) || profile.Advanced.ContainsKey(f.Env)).GroupBy(f=>f.Key)
                    .ToDictionary(g=>g.Key,g=>install.Managed(g.First().Env) ? "Set by a launch setting" : "Set on Advanced: "+g.First().Env)
            };
        }
        void WebCatalogSet(JsonElement request) {
            bool advanced=request.GetProperty("mode").GetString()=="advanced";
            string key=request.GetProperty("key").GetString();
            string value=request.TryGetProperty("value",out var v) && v.ValueKind==JsonValueKind.String ? v.GetString() : null;
            if(value!=null && value.Length>4096) throw new ArgumentException("Input too long.");
            var field=(advanced ? install.EnvFields.Concat(UnlistedVariables()) : install.GameFields).FirstOrDefault(f=>f.Key==key);
            if(field==null) throw new ArgumentException("Unknown setting.");
            Apply(()=>{
                if(advanced) {
                    if(install.Managed(key)) throw new InvalidOperationException("Controlled by a launch setting.");
                    // Null puts back Liveleek's own starting value; blank clears the variable.
                    string start;
                    install.RefuseVariable(profile,key,value ?? (AdvancedDefaults.TryGetValue(key,out start) ? start : null));
                    if(value==null && AdvancedDefaults.TryGetValue(key,out start)) profile.Advanced[key]=start;
                    else if(String.IsNullOrWhiteSpace(value)) profile.Advanced.Remove(key);
                    // The same rule as the field on Settings, Launch: the game refuses any other name.
                    else if(key==NameKey) profile.Advanced[key]=CleanPlayerName(value);
                    else {
                        // A word a switch knows is stored the way the runtime spells it: some of
                        // them it compares letter by letter (LARP_NO_VIGNETTE=tint).
                        string typed=value.Trim();
                        var quick=Quick.All.FirstOrDefault(q=>String.Equals(q.Key,key,StringComparison.OrdinalIgnoreCase));
                        profile.Advanced[key]=quick?.Values.FirstOrDefault(x=>x.Length>0 && String.Equals(x,typed,StringComparison.OrdinalIgnoreCase)) ?? typed;
                    }
                    Save();
                } else {
                    if(install.Managed(field.Env) || profile.Advanced.ContainsKey(field.Env)) throw new InvalidOperationException("Controlled by a launch setting or an Advanced variable.");
                    if(install.GameExe(profile).Length==0) throw new InvalidOperationException("Choose the game folder in Game files first.");
                    if(Running) throw new InvalidOperationException("Close the game before changing its saved settings.");
                    string choice=String.IsNullOrWhiteSpace(value) ? "default" : value.Trim();
                    if(choice!="default" && !field.Choices.Select(c=>c.Trim()).Contains(choice)) throw new ArgumentException("Unknown option.");
                    Install.RefuseSetting(profile,field.Key,choice);
                    Install.UpdateIni(install.SettingsFile(profile),new Dictionary<Field,string>{{field,choice}});
                }
                message.Text="Saved";
            });
        }
        /// Every runtime variable back to Liveleek's own starting values. The player's name, the
        /// switch beside it and the folder to go back to are kept as entries here too, but they are
        /// set elsewhere, and the question says that launch settings are not touched.
        void WebCatalogReset() {
            Apply(()=>{
                install.RefuseVariable(profile,Install.ThreadsKey,null);
                var fresh=new Dictionary<string,string>(AdvancedDefaults,StringComparer.OrdinalIgnoreCase);
                foreach(string keep in new[]{ NameKey, Profile.NameInModsKey, Profile.DataBeforeKey, Profile.DataInPlaceKey, Profile.DataNotYetKey, Profile.TextureAutoKey, Profile.PreReleasesKey, Profile.SkippedPreKey }) { string was; if(profile.Advanced.TryGetValue(keep,out was)) fresh[keep]=was; }
                profile.Advanced=fresh;
                Save();
                message.Text="Advanced variables are back to Liveleek's defaults.";
            });
        }

        // ---- other builds' saves ---------------------------------------------------------------

        // Three lists, joined by SavesList: what is in Liveleek's own folder and the folder in use
        // (read again whenever one of them changes), folders added by hand, and the last search.
        // A copy or a switch replaces only the first; up to the review of 1.3.58 it threw away
        // everything the drive walk had found and every folder added by hand.
        List<SaveSet> savesOwn=new List<SaveSet>(), savesAdded=new List<SaveSet>(), savesSearched;
        /// A copy into the title folder `savesCut` was cut short: the backups it made (SaveSearch.Unfinished).
        /// `savesUnsure` says why that could not be read.
        string[] savesUnfinished;
        string savesCut, savesUnsure;
        /// Where the search looks instead of this PC's drives and AppData (the self-test only).
        internal string[] SavesRoots, SavesAppData;
        /// Shows a finished search without running one (the preview pictures only).
        internal void ShowSaves(SaveSearch.Result result,bool open) {
            savesSearched=result.Sets.ToList(); savesPlaces=result.Places; savesTimedOut=result.TimedOut; savesSearching=false; savesOpen=open; savesDone=null;
            SavesReadOwn(); savesFor=SavesKey();
        }
        bool savesOpen, savesSearching, savesTimedOut;
        int savesPlaces, savesRound;
        string savesDone, savesFor;
        CancellationTokenSource savesCancel;

        /// The title folder the runtime uses in the data folder: the id in the game folder's
        /// manifest, 00000000 when that has none (run.rs), and the title's own while no game
        /// folder is chosen yet.
        string SavesTitle() { return SavesTitle(install,profile); }
        static string SavesTitle(Install install,Profile profile) {
            try {
                if(install.GameExe(profile).Length==0) return SaveSearch.Title;
                return Path.GetFileName(Path.GetDirectoryName(install.SettingsFile(profile)));
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(System.Xml.XmlException) { }
            return SaveSearch.Title;
        }
        string GameFolder() {
            string exe=install.GameExe(profile);
            return exe.Length==0 ? "" : Path.GetDirectoryName(exe);
        }
        /// Another build's folder is used in place now.
        bool SavesShared { get { return !String.IsNullOrWhiteSpace(profile.DataBeforeUse); } }
        /// Liveleek's own data folder, whether it is the one in use or not. Copies go there.
        string SavesHome() { return SavesShared ? install.Full(profile.DataBeforeUse) : install.Data(profile); }
        /// Play refuses while saves are missing that a copy cut short left in a backup, and while
        /// the folder used in place is not there: the game would start from the beginning in a new,
        /// empty folder.
        internal void RefuseBrokenSaves() { RefuseBrokenSaves(install,profile); }
        /// Also asked by --play, which has no window (QuickPlay).
        internal static void RefuseBrokenSaves(Install install,Profile profile) {
            string used=install.Data(profile); bool shared=!String.IsNullOrWhiteSpace(profile.DataBeforeUse);
            // Two games on one folder replace each other's saves, and in place the other may be that build's own.
            if(shared) SaveSearch.RefuseRunning();
            if(shared && !Directory.Exists(used)) throw new InvalidOperationException("The folder Liveleek uses for saves is not there: "+used+". Connect its drive, or open Game files, Saves from another build, and go back to Liveleek's own folder.");
            string broken=SaveSearch.CutShort(Path.Combine(used,SavesTitle(install,profile)));
            if(broken!=null) throw new InvalidOperationException(broken);
        }

        List<SaveSet> SavesList() {
            string title=SavesTitle();
            var ids=new HashSet<string>();
            var all=savesOwn.Concat(savesAdded).Concat(savesSearched ?? new List<SaveSet>()).Where(s=>ids.Add(s.Id)).ToList();
            SaveSearch.Mark(all,Path.Combine(install.Data(profile),title),Path.Combine(SavesHome(),title),title);
            // Of the two folders Liveleek has to do with, only what was read of them last counts:
            // an older search still knows saves that are not in place any more.
            return all.Where(s=>!s.Own && !s.Home || savesOwn.Contains(s)).ToList();
        }
        void SavesReadOwn() {
            string title=SavesTitle(), home=SavesHome(), used=install.Data(profile);
            var sets=SaveSearch.SetsIn(home,"Liveleek",SaveSearch.OwnFound,title,true);
            SavesReadCut();
            if(SavesShared) sets.AddRange(SaveSearch.SetsIn(used,SaveSearch.BuildBeside(used),InPlaceFound,title).Where(set=>!sets.Any(s=>s.Id==set.Id)));
            savesOwn=sets;
            SavesNameInPlace();
        }
        /// The folder in use first, because the game does not start on it; then Liveleek's own.
        void SavesReadCut() {
            savesUnfinished=null; savesCut=savesUnsure=null;
            foreach(string data in new[]{ install.Data(profile), SavesHome() }.Distinct(StringComparer.OrdinalIgnoreCase)) {
                string at=Path.Combine(data,SavesTitle());
                try { savesUnfinished=SaveSearch.Unfinished(at); if(savesUnfinished!=null) { savesCut=at; return; } }
                catch(IOException e) { savesUnsure=savesUnsure ?? e.Message; }
            }
        }
        const string InPlaceFound="The folder Liveleek uses in place";
        /// The folder used in place goes by the name it had when it was chosen, once that is known:
        /// from its folder alone it can be an unknown build.
        void SavesNameInPlace() {
            foreach(var set in savesOwn.Where(s=>s.Found==InPlaceFound)) {
                var known=savesAdded.Concat(savesSearched ?? new List<SaveSet>()).FirstOrDefault(s=>s.Id==set.Id);
                if(known!=null) { set.Build=known.Build; set.Found=known.Found; }
            }
        }
        /// What a search depends on: another data folder or game folder needs a new one.
        string SavesKey() { return String.Join("|",SavesHome(),install.Data(profile),GameFolder(),SavesTitle()); }
        void SavesSearch() {
            if(savesCancel!=null) savesCancel.Cancel();
            var cancel=savesCancel=new CancellationTokenSource();
            string own=SavesHome(), used=SavesShared ? install.Data(profile) : null, game=GameFolder(), title=SavesTitle();
            string[] roots=SavesRoots, appData=SavesAppData;
            savesFor=SavesKey(); savesRound++;
            savesSearching=true; savesTimedOut=false;
            Action<SaveSearch.Result,bool,string> show=(result,finished,problem)=> {
                // Taken here, on the search's own thread: it goes on adding to the list.
                var sets=result.Sets.ToList(); int places=result.Places; bool timedOut=result.TimedOut;
                if(IsDisposed || cancel.IsCancellationRequested) return;
                try {
                    BeginInvoke(new Action(()=> {
                        if(cancel.IsCancellationRequested) return;
                        savesSearched=sets; savesPlaces=places; SavesNameInPlace();
                        if(finished) { savesSearching=false; savesTimedOut=timedOut; if(problem!=null) savesDone=problem; }
                        Push();
                    }));
                } catch(InvalidOperationException) { }
            };
            Task.Run(()=> {
                var last=new SaveSearch.Result();
                try { show(SaveSearch.Find(own,game,title,true,TimeSpan.FromSeconds(12),cancel.Token,r=>{ last=r; show(r,false,null); },roots,appData,used),true,null); }
                catch(Exception error) { show(last,true,"The search stopped early: "+error.Message); }
            });
        }
        /// Reads the folders added by hand once more, and with `searched` (the window was opened
        /// again) those of the last search too, so that what was played since is shown. The drives
        /// are not walked for that. A new search brings its own list and needs only the first.
        void SavesRefresh(bool searched) {
            int round=++savesRound;
            string title=SavesTitle(), home=SavesHome();
            var folders=savesAdded.Concat(searched ? savesSearched : new List<SaveSet>()).Select(s=>s.Data).Distinct(StringComparer.OrdinalIgnoreCase).Where(d=>!SaveSearch.Same(d,home)).ToList();
            if(folders.Count==0) return;
            Task.Run(()=> {
                var now=folders.SelectMany(d=>SaveSearch.SetsIn(d,"","",title,true)).GroupBy(s=>s.Id).ToDictionary(g=>g.Key,g=>g.First());
                try {
                    BeginInvoke(new Action(()=> {
                        if(round!=savesRound || searched && savesSearching) return;
                        Func<List<SaveSet>,List<SaveSet>> renew=list=>list.Where(s=>now.ContainsKey(s.Id)).Select(s=>{ var n=now[s.Id]; if(n.Backup==null) { n.Build=s.Build; n.Found=s.Found; } return n; }).ToList();
                        savesAdded=renew(savesAdded);
                        if(searched) savesSearched=renew(savesSearched);
                        Push();
                    }));
                } catch(InvalidOperationException) { }
            });
        }
        void RefuseRunningGame() {
            if(Running) throw new InvalidOperationException("Close the game first.");
            SaveSearch.RefuseRunning();
        }
        /// Changes the data folder on the disk and in memory, or neither. When another window's settings
        /// were just taken in, those stay: putting this window's back would undo them at the next save.
        void SavesPoint(string data,string before,bool notYet=false) {
            string wasData=profile.Data, wasBefore=profile.DataBeforeUse; bool wasNotYet=profile.DataNotYet;
            profile.Data=data; profile.DataBeforeUse=before; profile.DataNotYet=notYet;
            try { Save(); } catch(Exception e) when(e.Message!=Install.ChangedElsewhere) { profile.Data=wasData; profile.DataBeforeUse=wasBefore; profile.DataNotYet=wasNotYet; throw; }
        }
        /// After a copy or a switch: only what it can have changed is read again. A search that
        /// is still running goes on.
        void SavesChanged(string said) {
            savesRound++;
            SavesReadOwn();
            savesFor=savesFor==null ? null : SavesKey();
            // Game files shows the data folder in a box of its own; Save there would write the old one
            // back. Only when it changed: drawn anew, the page forgets what was typed and not saved.
            if(page=="Files" && filesData!=profile.Data) ShowPage(page);
            savesDone=said; message.Text=said;
        }
        /// Something that changes saves or the folder in use. When it fails, what is on the disk is read
        /// again all the same: a copy that could not be taken back is put back from this window.
        void SavesChange(Action change) {
            Apply(()=>{
                savesDone=null;
                try { RefuseRunningGame(); change(); } catch { SavesReadOwn(); throw; }
            });
        }
        /// Liveleek's own folder is remembered while another is in use, and may have been moved, or be on
        /// a drive that is not connected. Going there makes a new one, and the game starts from the
        /// beginning: only when the player was told and agreed (`missing`).
        bool SavesHomeLost { get { return SavesShared && !profile.DataNotYet && !Directory.Exists(SavesHome()); } }
        /// Nothing is lost for someone who had not started the game with Liveleek before that: the folder
        /// was never made.
        bool SavesHomeNew { get { return SavesShared && profile.DataNotYet && !Directory.Exists(SavesHome()); } }
        /// Asked while Liveleek uses its own folder. The first start of the game makes that and the logs
        /// (Program.FirstRun). A drive that is not there may hold it.
        bool SavesNeverMade() {
            string home=SavesHome();
            return !Directory.Exists(home) && !Directory.Exists(install.Logs(profile)) && Directory.Exists(Path.GetPathRoot(home));
        }
        void RefuseLostHome(JsonElement request) {
            JsonElement told;
            if(SavesHomeLost && !(request.TryGetProperty("missing",out told) && told.ValueKind==JsonValueKind.True))
                throw new InvalidOperationException("Liveleek's own data folder is not there: "+SavesHome()+". Connect its drive or put the folder back, then try again. Nothing was changed.");
        }
        /// The set a request names, as it is on the disk now. `last` is the newest save the page
        /// showed: what the player agreed to must still be what is there.
        SaveSet SavesChosen(JsonElement request) {
            string id=request.GetProperty("id").GetString(), title=SavesTitle();
            var listed=SavesList().FirstOrDefault(s=>s.Id==id);
            if(listed==null) throw new InvalidOperationException("Those saves are no longer listed. Search again.");
            var set=SaveSearch.Again(listed,title);
            if(set==null) throw new InvalidOperationException("Those saves are no longer there. Search again.");
            SaveSearch.Mark(new[]{set},Path.Combine(install.Data(profile),title),Path.Combine(SavesHome(),title),title);
            JsonElement last;
            if(request.TryGetProperty("last",out last) && last.ValueKind==JsonValueKind.String && last.GetString()!=(Iso(set.LastPlayedUtc) ?? "")) {
                foreach(var list in new[]{ savesOwn, savesAdded, savesSearched }) { int at=list==null ? -1 : list.FindIndex(s=>s.Id==id); if(at>=0) list[at]=set; }
                throw new InvalidOperationException("Those saves have changed since the list was read. It shows them as they are now: look again, then choose.");
            }
            return set;
        }
        void WebSaves(JsonElement request) {
            string action=request.GetProperty("action").GetString();
            switch(action) {
                case "open":
                    savesOpen=true; savesDone=null; SavesReadOwn();
                    if(savesSearching ? savesFor!=SavesKey() : savesSearched==null || savesFor!=SavesKey()) { SavesSearch(); SavesRefresh(false); }
                    else SavesRefresh(!savesSearching);
                    break;
                case "close": savesOpen=false; savesDone=null; break;
                case "search": savesDone=null; SavesReadOwn(); SavesSearch(); SavesRefresh(false); break;
                case "browse":
                    Apply(()=>{
                        using(var dialog=new FolderBrowserDialog { Description="The other build's folder, or its data folder" })
                            if(dialog.ShowDialog(DialogOwner)==DialogResult.OK) SavesAdd(dialog.SelectedPath);
                    });
                    break;
                case "copy":
                    SavesChange(()=>{
                        var set=SavesChosen(request);
                        if(set.Home) throw new InvalidOperationException(SavesShared ? "Those saves are in Liveleek's own folder already. Go back to it instead." : "Those are the saves Liveleek already uses.");
                        RefuseLostHome(request);
                        // Always into Liveleek's own folder: with another build's in use, `Data` is that build's.
                        string said=SaveSearch.Copy(set,Path.Combine(SavesHome(),SavesTitle()),DateTime.Now);
                        if(SavesShared) {
                            try { SavesPoint(profile.DataBeforeUse,null); said+=" Liveleek uses its own folder again."; }
                            catch(Exception e) when(e is IOException || e is UnauthorizedAccessException) {
                                savesDone=said;
                                throw new IOException("The saves were copied, but liveleek.json could not be written ("+e.Message.TrimEnd('.')+"), so Liveleek still uses "+install.Data(profile)+".",e);
                            }
                            // Another window is saving, or has changed the settings (Install.Alone, Unchanged).
                            catch(InvalidOperationException e) {
                                savesDone=said;
                                throw new InvalidOperationException("The saves were copied into Liveleek's own folder, but another Liveleek window was changing the settings. The game now uses the saves in "+install.Data(profile)+".",e);
                            }
                        }
                        SavesChanged(said);
                    });
                    break;
                // A copy that was cut short is taken back, in the folder the window shows it for. The
                // folder in use stays the one it is.
                case "mend":
                    SavesChange(()=>{
                        SavesReadCut();
                        SavesChanged(SaveSearch.Mend(savesCut ?? Path.Combine(SavesHome(),SavesTitle()),DateTime.Now));
                    });
                    break;
                case "use":
                    SavesChange(()=>{
                        var set=SavesChosen(request);
                        if(set.Own) throw new InvalidOperationException("Those are the saves Liveleek already uses.");
                        if(set.Home) throw new InvalidOperationException("Those saves are in Liveleek's own folder. Go back to it instead.");
                        if(!set.InPlace || !Directory.Exists(set.Saves)) throw new InvalidOperationException("That folder is not laid out so that Liveleek could use it where it is. Copy it instead.");
                        if(install.AmongRuns(set.Data)) throw new InvalidOperationException("That folder is a benchmark's copy, and is removed again. Copy the saves instead.");
                        string home=SavesHome();
                        bool notYet=SavesShared ? profile.DataNotYet : SavesNeverMade();
                        SavesPoint(install.Relative(set.Data),SavesShared ? profile.DataBeforeUse : String.IsNullOrWhiteSpace(profile.Data) ? "data" : profile.Data,notYet);
                        SavesChanged("Liveleek now uses "+set.Data+"."+(SavesHomeNew ? "" : " Its own saves stay as they are in "+home+"."));
                    });
                    break;
                case "own":
                    SavesChange(()=>{
                        if(!SavesShared) throw new InvalidOperationException("Liveleek already uses its own data folder.");
                        RefuseLostHome(request);
                        bool lost=SavesHomeLost, fresh=SavesHomeNew;
                        SavesPoint(profile.DataBeforeUse,null);
                        SavesChanged("Liveleek uses its own data folder again: "+install.Data(profile)+"."+(lost ? " It is not there, so the game makes a new one and starts from the beginning." : fresh ? " It has no saves yet, so the game starts from the beginning." : ""));
                    });
                    break;
                default: throw new ArgumentException("Unknown saves request.");
            }
        }
        internal void SavesAdd(string picked) {
            string title=SavesTitle();
            var sets=new List<SaveSet>();
            // Not the benchmark's download: it is nobody's progress.
            foreach(string data in SaveSearch.DataFolders(picked).Where(d=>!BenchmarkSave.Holds(install,d)))
                foreach(var set in SaveSearch.SetsIn(data,SaveSearch.BuildBeside(data),"The folder you chose",title,true))
                    if(!sets.Any(s=>s.Id==set.Id)) sets.Add(set);
            if(sets.Count==0) throw new InvalidOperationException("No saves were found in that folder. Choose the build's own folder, or the data folder inside it.");
            // (A refresh under way does not know these yet and would drop them.)
            savesRound++;
            savesAdded=savesAdded.Where(s=>!sets.Any(n=>n.Id==s.Id)).Concat(sets).ToList();
            savesDone="Added "+(sets.Count==1 ? "1 set of saves" : sets.Count+" sets of saves")+" from that folder.";
        }
        static string Iso(DateTime? utc) { return utc==null ? null : DateTime.SpecifyKind(utc.Value,DateTimeKind.Utc).ToString("o"); }
        object WebSavesView() {
            if(!savesOpen && savesSearched==null && !savesSearching) return null;
            string used=install.Data(profile), home=SavesHome(), title=SavesTitle();
            bool shared=SavesShared;
            var list=SavesList();
            var now=list.FirstOrDefault(s=>s.Own);
            return new {
                open=savesOpen, searching=savesSearching, places=savesPlaces, timedOut=savesTimedOut, done=savesDone, running=Running,
                destination=Path.Combine(home,title), home, used,
                // Another build's folder is in use, and whether it is there.
                elsewhere=shared, lost=shared && !Directory.Exists(used), usedBy=shared && now!=null ? now.Build : null,
                // Liveleek's own folder is not where it was when the other one was chosen.
                homeLost=SavesHomeLost,
                // It was never made: there are no saves of its own yet.
                homeNew=SavesHomeNew,
                // A copy cut short: its backups, the folder it was made into, and whether that is another
                // build's; or why it is not known whether there is one.
                unfinished=savesUnfinished, unfinishedIn=savesCut, unfinishedElsewhere=savesCut!=null && !SaveSearch.Same(savesCut,Path.Combine(home,title)), unsure=savesUnsure,
                sets=list.OrderByDescending(s=>s.Own).ThenByDescending(s=>s.Home).ThenBy(s=>s.Backup!=null).ThenByDescending(s=>s.LastPlayedUtc ?? DateTime.MinValue).Select(s=>new {
                    id=s.Id, build=s.Build, found=s.Own && !shared ? "In use by this launcher now" : s.Found, folder=s.Folder, own=s.Own, home=s.Home, backup=s.Backup!=null, loads=s.Loads,
                    inPlace=s.InPlace && !s.Own && !s.Home, storage=s.HasStorage, note=s.Note,
                    last=Iso(s.LastPlayedUtc),
                    best=s.Slots.Where(x=>x.Story!=null).Select(x=>x.Story).Max(),
                    slots=s.Slots.Select(x=>new {
                        name=x.Auto ? "Autosave" : x.Slot>=0 ? "Slot "+(x.Slot+1) : x.Container,
                        auto=x.Auto, label=x.Label, story=x.Story, saved=Iso(x.SavedUtc), newest=x.Newest, problem=x.Problem
                    }).ToArray()
                }).ToArray()
            };
        }
    }
}
