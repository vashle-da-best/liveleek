using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;

namespace Liveleek {
    /// One run of the benchmark (1.3.58; not Bench.cs, which times the launcher's own page).
    /// The folder of a run is <install>\benchmark\run-<time>\ with
    ///   title\    the data folder the game is given: copies of one save and the Player record beside
    ///             it (the downloaded ones, or the player's own when he asks for that), and of the
    ///             player's: the game's settings container, its storage folder, settings.ini,
    ///             menu_style.ini and controls.ini. Removed afterwards.
    ///   results\  status.json while it runs and result.json at its end, written by the runtime, and
    ///             save.json, written here: which save it was.
    ///             After a crash also crashes.log and the newest dump, which were in title\.
    ///   in-use.lock  held open from the first moment to the last: the folder is this run's.
    /// The player's own data folder is only read, and listed before and after. No folder here is
    /// called `data`: the search for other builds' saves would offer it.
    internal sealed class BenchmarkRun {
        internal const string Format="liveleek-benchmark-1";
        internal const string SaveFirst="Start the game and save once first.";
        /// The downloaded save brings no settings container. Without one the game opens with its first
        /// screens (its terms, the brightness), and the benchmark's presses of A would answer them in
        /// the player's place. So the player goes through them once himself.
        internal const string SettingsFirst="Start the game once with Play first and go through its first screens. The game saves settings there that the benchmark needs. You do not need a save of your own.";
        static readonly Regex RunName=new Regex(@"^run-\d{8}-\d{6}(-\d+)?\z");

        internal string Folder, Player;
        internal string Title { get { return Path.Combine(Folder,"title"); } }
        internal string Results { get { return Path.Combine(Folder,"results"); } }
        internal string Controls { get { return Path.Combine(Title,"controls.ini"); } }
        internal string Id { get { return Path.GetFileName(Folder); } }
        /// The save the run is flown from, in words, and what the player should know about the copies.
        internal string Save="";
        /// From the player's own save, not the downloaded one.
        internal bool Own;
        /// The bytes of the save as one hash: only runs with the same one are compared.
        internal string SaveId="";
        internal readonly List<string> Notes=new List<string>();
        SortedDictionary<string,(long,long)> before;
        readonly List<string> beforeUnread=new List<string>();
        /// What was copied: the name below title\ and the size.
        readonly SortedDictionary<string,long> copied=new SortedDictionary<string,long>(StringComparer.OrdinalIgnoreCase);
        FileStream held;

        internal static string Root(Install install) { return Path.Combine(install.Root,"benchmark"); }
        /// Without the benchmark's files in the package the button is there, but cannot be pressed.
        internal static bool Available(Install install) { return File.Exists(Path.Combine(install.Root,"assets","benchmark","benchmark.json")); }

        static bool Link(string path) { return (File.GetAttributes(path) & FileAttributes.ReparsePoint)!=0; }
        static bool Disk(Exception e) { return e is IOException || e is UnauthorizedAccessException; }
        /// Every file below a folder with its size and the time it was last written. Links are read
        /// through: saves that were moved to another drive are the player's too. What cannot be read
        /// goes into `unread` by its name; without that list it is an error.
        internal static SortedDictionary<string,(long,long)> Listing(string folder,List<string> unread=null) {
            var files=new SortedDictionary<string,(long,long)>(StringComparer.OrdinalIgnoreCase);
            List(new DirectoryInfo(folder),"",files,unread,new HashSet<string>(StringComparer.OrdinalIgnoreCase));
            return files;
        }
        static void List(DirectoryInfo at,string name,SortedDictionary<string,(long,long)> files,List<string> unread,HashSet<string> links) {
            try {
                foreach(var entry in at.EnumerateFileSystemInfos()) {
                    string below=Path.Combine(name,entry.Name);
                    string real=(entry.Attributes & FileAttributes.ReparsePoint)!=0 ? SaveSearch.Final(entry.FullName) : null;
                    if(entry is DirectoryInfo inner) {
                        // Each target once: a link that leads back up would never end.
                        if(real==null) List(inner,below,files,unread,links);
                        else if(links.Add(real)) List(new DirectoryInfo(real),below,files,unread,links);
                        continue;
                    }
                    try {
                        // Asked again: what the folder says of a file that is open can be behind.
                        var file=new FileInfo(real ?? entry.FullName);
                        files[below]=(file.Length,file.LastWriteTimeUtc.Ticks);
                    } catch(Exception e) when(unread!=null && Disk(e)) { unread.Add(below); }
                }
            } catch(Exception e) when(unread!=null && Disk(e)) { unread.Add(name); }
        }
        static void NoLink(string path) {
            if(Link(path)) throw new InvalidOperationException("The benchmark copies files only, and "+Path.GetFileName(path)+" is a link.");
        }
        static IOException Unread(string what,Exception why) {
            return new IOException(what+" could not be read, so the benchmark was not started. Close any program that uses it, or check that you are allowed to open it, then try again.",why);
        }
        /// Reads something the copy depends on; when that fails, says in words what it was.
        static T Read<T>(string what,Func<T> read) {
            try { return read(); } catch(Exception e) when(Disk(e)) { throw Unread(what,e); }
        }
        /// Called before each file is copied; the tests break the copy there.
        internal static Action<string> CopyStep;
        /// The bytes, never a link, and without a read-only mark, which would keep the copy from being removed.
        void Copy(string from,string to,string what) {
            Read(what,()=>{ NoLink(from); return true; });
            Directory.CreateDirectory(Path.GetDirectoryName(to));
            using(var input=Read(what,()=>new FileStream(from,FileMode.Open,FileAccess.Read,FileShare.Read)))
            using(var output=new FileStream(to,FileMode.CreateNew,FileAccess.Write,FileShare.None)) {
                CopyStep?.Invoke(from);
                input.CopyTo(output);
                copied[Path.GetRelativePath(Title,to)]=input.Length;
            }
        }
        void CopyFolder(string from,string to,string what) {
            Read(what,()=>{ NoLink(from); return true; });
            Directory.CreateDirectory(to);
            foreach(string dir in Read(what,()=>Directory.GetDirectories(from))) CopyFolder(dir,Path.Combine(to,Path.GetFileName(dir)),what);
            foreach(string file in Read(what,()=>Directory.GetFiles(from))) Copy(file,Path.Combine(to,Path.GetFileName(file)),what);
        }
        /// The container's own name, before ~<hash>.
        static string Container(string folder) {
            string name=Path.GetFileName(folder); int cut=name.IndexOf('~');
            return cut<0 ? name : name.Substring(0,cut);
        }
        static bool Gone(string folder) { return folder.EndsWith(".gone",StringComparison.OrdinalIgnoreCase); }

        const string LockName="in-use.lock";
        /// Null when another run has it. Windows lets go of it, and removes it, with the process.
        static FileStream Lock(string folder,FileMode mode) {
            try { return new FileStream(Path.Combine(folder,LockName),mode,FileAccess.ReadWrite,FileShare.None,1,FileOptions.DeleteOnClose); }
            catch(Exception e) when(Disk(e)) { return null; }
        }
        /// Makes a folder that is this run's alone. Two launchers can want the same name at once: the
        /// one that made the lock file in it has it, and only a folder with nothing else in it is new.
        void Claim(string root) {
            string stamp="run-"+DateTime.Now.ToString("yyyyMMdd-HHmmss");
            for(int n=1;n<=20;n++) {
                Folder=Path.Combine(root,n==1 ? stamp : stamp+"-"+n);
                if(Directory.Exists(Folder) || File.Exists(Folder)) continue;
                Directory.CreateDirectory(Folder);
                held=Lock(Folder,FileMode.CreateNew);
                if(held!=null && Directory.GetFileSystemEntries(Folder).Length==1) return;
                Release();
                // Only when it is empty: it may be the other one's by now.
                try { Directory.Delete(Folder); } catch(IOException) { } catch(UnauthorizedAccessException) { }
            }
            throw new IOException("No folder could be made for this run in "+root+". Check that Liveleek may write there, then try again.");
        }
        /// From now on the folder is nobody's: Tidy may remove what is left of the copies.
        internal void Release() { held?.Dispose(); held=null; }

        static string Print(string container) {
            using(var all=IncrementalHash.CreateHash(HashAlgorithmName.SHA256)) {
                foreach(string file in Directory.GetFiles(container,"*",SearchOption.AllDirectories).OrderBy(f=>f,StringComparer.Ordinal)) {
                    var bytes=File.ReadAllBytes(file);
                    all.AppendData(System.Text.Encoding.UTF8.GetBytes(Path.GetFileName(file)+"|"+bytes.Length+"|")); all.AppendData(bytes);
                }
                return Convert.ToHexString(all.GetHashAndReset()).ToLowerInvariant();
            }
        }
        /// Whether the settings a run from the downloaded save needs are there. Also yes when that cannot
        /// be read just now: the start looks again and says so.
        internal static bool SettingsThere(Install install,Profile profile,string title) {
            try {
                string place=Path.Combine(install.Data(profile),title,"saves",SaveSearch.User,BenchmarkSave.ForRun.First().Split('/')[3]);
                return SaveSearch.There(place) && Directory.GetDirectories(place).Where(f=>!Gone(f) && Container(f).StartsWith("Settings",StringComparison.OrdinalIgnoreCase)).Select(SaveSearch.ReadContainer).Any(s=>s!=null && (s.Loads || s.Unread));
            } catch(Exception e) when(Disk(e) || e is ArgumentException || e is NotSupportedException) { return true; }
        }
        /// Makes the run's folder. Throws in words, and leaves nothing behind, when there is no
        /// save or no settings container to copy. `mine`: from the player's own newest save, else from
        /// the downloaded one, which is checked here, before anything is made, and again as a copy.
        internal static BenchmarkRun Prepare(Install install,Profile profile,string title,bool mine) {
            const string saves="Your saves folder", own="What the game keeps of its settings beside your saves", store="Your storage folder";
            string player=install.Data(profile), used=Path.Combine(player,title), user=Path.Combine(used,"saves",SaveSearch.User);
            string stored=BenchmarkSave.Place(install), refused=mine ? null : BenchmarkSave.Refusal(install);
            if(refused!=null) throw new InvalidOperationException(refused);
            if(!mine && !SaveSearch.Same(title,SaveSearch.Title)) throw new InvalidOperationException("The downloaded save does not belong to this edition of the game. Use a copy of your own save instead.");
            var run=new BenchmarkRun { Player=player, Own=mine };
            // Before anything is chosen, so that a save made meanwhile is noticed.
            run.before=Listing(player,run.beforeUnread);
            // Where the runtime looks: saves\<its one user>\<service configuration>\<container>.
            var found=new List<(string Service,string Folder,SaveSlot Slot)>();
            if(mine && Directory.Exists(user)) foreach(string service in Read(saves,()=>Directory.GetDirectories(user))) foreach(string folder in Read(saves,()=>Directory.GetDirectories(service))) {
                if(!Container(folder).StartsWith("SARC",StringComparison.OrdinalIgnoreCase) || Gone(folder)) continue;
                var slot=SaveSearch.ReadContainer(folder);
                if(slot!=null && (slot.Unread || slot.Loads && slot.SavedUtc!=null)) found.Add((service,folder,slot));
            }
            if(mine && found.Count==0) throw new InvalidOperationException(SaveFirst);
            // The newest one saved by hand, else the newest autosave. One that cannot be read may be the
            // newest: an older one in its place would be another place in the game, without a word.
            bool auto=mine && found.All(x=>x.Slot.Auto);
            var choice=found.Where(x=>x.Slot.Auto==auto).ToList();
            if(choice.Any(x=>x.Slot.Unread)) throw Unread("One of your saves",null);
            var save=choice.OrderByDescending(x=>x.Slot.SavedUtc).FirstOrDefault();
            string flown=mine ? save.Folder : Path.GetDirectoryName(Path.GetDirectoryName(BenchmarkSave.At(stored,BenchmarkSave.ForRun.First(f=>f.Contains("/SARC")))));
            // The settings are the player's in both cases, from beside the save or where it would be.
            string place=mine ? save.Service : Path.Combine(user,Path.GetFileName(Path.GetDirectoryName(flown)));
            var beside=Read(saves,()=>SaveSearch.There(place) ? Directory.GetDirectories(place) : new string[0]).Where(f=>!Gone(f)).ToList();
            // The container the game keeps its own settings (and the accepted terms) in: SettingsProfileSettings.
            var kept=beside.Where(f=>Container(f).StartsWith("Settings",StringComparison.OrdinalIgnoreCase)).Select(f=>(Folder:f,Slot:SaveSearch.ReadContainer(f))).ToList();
            if(kept.Any(x=>x.Slot?.Unread==true)) throw Unread(own,null);
            var settings=kept.Where(x=>x.Slot?.Loads==true).Select(x=>x.Folder).ToList();
            if(settings.Count==0) throw new InvalidOperationException(mine ? SaveFirst : SettingsFirst);
            // The downloaded save has its own.
            var record=beside.Where(f=>mine).Where(f=>Container(f).Equals("Player",StringComparison.OrdinalIgnoreCase)).ToList();
            run.Save=!mine ? BenchmarkSave.Pin.Title+", published by PoolBoyVI (downloaded)" : (save.Slot.Label ?? "a save without a name")+", "+save.Slot.SavedUtc.Value.ToLocalTime().ToString("d MMMM yyyy, HH:mm",System.Globalization.CultureInfo.InvariantCulture)+(auto ? " (autosave)" : "");
            if(mine && record.Count==0) run.Notes.Add("There is no player record beside your saves, so the game was started without one.");

            string root=Root(install); Directory.CreateDirectory(root);
            if(Link(root)) throw new InvalidOperationException("The benchmark folder is a link. Remove it and try again.");
            run.Claim(root);
            try {
                Directory.CreateDirectory(run.Results);
                string to=Path.Combine(run.Title,title), into=Path.Combine(to,"saves",SaveSearch.User,Path.GetFileName(place));
                foreach(string folder in settings) run.CopyFolder(folder,Path.Combine(into,Path.GetFileName(folder)),own);
                foreach(string folder in record) run.CopyFolder(folder,Path.Combine(into,Path.GetFileName(folder)),"The player record beside your saves");
                if(mine) run.CopyFolder(flown,Path.Combine(into,Path.GetFileName(flown)),"Your save "+run.Save);
                else {
                    foreach(string file in BenchmarkSave.ForRun) run.Copy(BenchmarkSave.At(stored,file),BenchmarkSave.At(run.Title,file),"The downloaded save");
                    // It may have been changed or removed since the check above.
                    if(BenchmarkSave.Check(run.Title,BenchmarkSave.Flown)!=BenchmarkSave.State.Ready) throw new IOException("The downloaded save changed while it was being copied, so the benchmark was not started. Try again.");
                }
                run.SaveId=Print(Path.Combine(into,Path.GetFileName(flown)));
                // The game's own graphics settings are in here (storage\settings\settings.xml). The folder
                // itself may be on another drive, as `saves` may.
                string storage=Path.Combine(used,"storage");
                if(Read(store,()=>SaveSearch.There(storage))) run.CopyFolder(SaveSearch.Final(storage),Path.Combine(to,"storage"),store);
                // In menu_style.ini the F10 menu keeps start options that the launcher leaves open.
                string ini=install.SettingsFile(profile), controls=install.ControlFile(profile);
                foreach(string file in new[]{ ini, Path.Combine(Path.GetDirectoryName(ini),"menu_style.ini") })
                    if(File.Exists(file)) run.Copy(file,Path.Combine(to,Path.GetFileName(file)),"Your "+Path.GetFileName(file));
                if(File.Exists(controls)) run.Copy(controls,run.Controls,"Your controls file");
                if(!run.PlayerUnchanged()) throw new IOException("Your saves changed while they were being copied. Close the program that uses them and try again.");
                if(!run.Whole()) throw new IOException("The copy of your saves is not complete, so the benchmark was not started. Try again.");
                // The player's own save goes without its name: the folder may be shown to others.
                Install.Write(Path.Combine(run.Results,"save.json"),JsonSerializer.Serialize(mine ? (object)new { own=true, id=run.SaveId } : new { own=false, id=run.SaveId, title=BenchmarkSave.Pin.Title, by="PoolBoyVI", source=BenchmarkSave.Pin.Page }));
                return run;
            } catch { run.Forget(); throw; }
        }
        /// Everything that was copied is there, and nothing else.
        internal bool Whole() { return Listing(Title).Select(f=>(f.Key,f.Value.Item1)).SequenceEqual(copied.Select(f=>(f.Key,f.Value))); }
        /// The profile the run is started from: a copy, with only what the benchmark needs changed.
        internal Profile Changed(Profile profile) {
            var codec=new JsonCodec();
            var copy=codec.Deserialize<Profile>(codec.Serialize(profile));
            copy.Data=Title; copy.Controls=Controls; copy.ModsEnabled=false;
            copy.Advanced["LARP_SKIP_INTRO"]="1"; copy.Advanced["LARP_BENCHMARK"]=Folder;
            copy.Advanced.Remove(Launcher.NameKey);
            return copy;
        }
        internal ProcessStartInfo Start(Install install,Profile profile) {
            var start=install.StartInfo(Changed(profile));
            // One set in Windows itself would be handed on.
            start.EnvironmentVariables.Remove(Launcher.NameKey);
            return start;
        }
        /// Compares the player's folder with how it was. `unseen` is what could not be read, then or now
        /// (an empty name: the whole folder), and is left out.
        bool Compare(out List<string> unseen) {
            var unread=new List<string>(); var now=Listing(Player,unread);
            var blind=unseen=unread.Union(beforeUnread,StringComparer.OrdinalIgnoreCase).ToList();
            Func<KeyValuePair<string,(long,long)>,bool> seen=f=>!blind.Any(b=>b.Length==0 || SaveSearch.Within(f.Key,b));
            return now.Where(seen).SequenceEqual(before.Where(seen));
        }
        internal bool PlayerUnchanged() { return Compare(out var unseen) && !unseen.Except(beforeUnread,StringComparer.OrdinalIgnoreCase).Any(); }
        /// What to tell the player about the folder after the run. Empty: it is as it was.
        internal string PlayerChange() {
            if(!Compare(out var unseen)) return "Files in your own data folder changed during the run. The benchmark does not use that folder, so another program may have written there.";
            return unseen.Count==0 ? "" : unseen.Contains("") ? "Your own data folder could not be compared with how it was before." :
                "Not all of your own data folder could be read, so this was not compared with how it was before: "+String.Join(", ",unseen.Take(5))+(unseen.Count>5 ? " and more." : ".");
        }

        // ---- cleaning up ---------------------------------------------------------------------

        /// Removes the copied data. False if something still holds it: the next start tries again.
        internal bool RemoveTitle() {
            for(int again=5;;again--) {
                try { if(Directory.Exists(Title)) Directory.Delete(Title,true); return true; }
                catch(IOException) { } catch(UnauthorizedAccessException) { Writable(Title); }
                if(again==0) return false;
                Thread.Sleep(100);
            }
        }
        /// A file marked read-only would keep the copies for ever. Links are not followed.
        internal static void Writable(string folder) {
            try {
                if(Link(folder)) return;
                var how=new EnumerationOptions { RecurseSubdirectories=true, AttributesToSkip=FileAttributes.ReparsePoint, IgnoreInaccessible=true };
                foreach(var entry in new DirectoryInfo(folder).EnumerateFileSystemInfos("*",how))
                    if((entry.Attributes & FileAttributes.ReadOnly)!=0) entry.Attributes&=~FileAttributes.ReadOnly;
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }
        /// To the results, in place of what is there under that name. An error if something still holds
        /// it after two seconds.
        void Keep(FileInfo file) {
            // A virus scanner may look at a new file for a moment.
            for(int again=20;;again--) {
                try { file.MoveTo(Path.Combine(Results,file.Name),true); return; }
                catch(Exception e) when(Disk(e) && again>0) { Thread.Sleep(100); }
            }
        }
        /// What the runtime was asked to write, or writes of a stall, lies in the folder that goes away too:
        /// stalls.log and rr-raw (LARP_RR_RAW_SAVE) at its top, samples-*.lsmp (LARP_SAMPLE) in the title's.
        void KeepWritten() {
            var top=new DirectoryInfo(Title);
            foreach(var folder in top.GetDirectories().Append(top).Where(d=>(d.Attributes & FileAttributes.ReparsePoint)==0))
                foreach(var file in folder.GetFiles("stalls.log").Concat(folder.GetFiles("samples-*.lsmp")).Where(f=>(f.Attributes & FileAttributes.ReparsePoint)==0))
                    try { Keep(file); } catch(IOException) { } catch(UnauthorizedAccessException) { }
            string raw=Path.Combine(Title,"rr-raw"), to=Path.Combine(Results,"rr-raw");
            if(Directory.Exists(raw) && !Link(raw) && !Directory.Exists(to)) Directory.Move(raw,to);
        }
        /// What the runtime writes when it crashes lies in the folder that goes away: crashes.log and
        /// the newest dump go to the results. Of the dumps (about 250 MB each) only the newest is kept,
        /// over all runs. True if there was anything of a crash.
        internal bool KeepCrash() {
            bool any=false;
            try {
                if(!Directory.Exists(Title) || Link(Title)) return false;
                Directory.CreateDirectory(Results);
                try { KeepWritten(); } catch(IOException) { } catch(UnauthorizedAccessException) { }
                foreach(var folder in new DirectoryInfo(Title).GetDirectories().Where(d=>(d.Attributes & FileAttributes.ReparsePoint)==0)) {
                    var dump=folder.GetFiles("crash-*.dmp").OrderByDescending(f=>f.LastWriteTimeUtc).FirstOrDefault();
                    foreach(var file in folder.GetFiles("crashes.log").Append(dump).Where(f=>f!=null && (f.Attributes & FileAttributes.ReparsePoint)==0))
                        { Keep(file); any=true; }
                    if(dump==null) continue;
                    foreach(string run in Directory.GetDirectories(Path.GetDirectoryName(Folder)).Where(f=>RunName.IsMatch(Path.GetFileName(f)) && !Link(f))) {
                        string results=Path.Combine(run,"results");
                        if(!Directory.Exists(results) || Link(results)) continue;
                        foreach(string old in Directory.GetFiles(results,"crash-*.dmp").Where(f=>!SaveSearch.Same(f,dump.FullName)))
                            try { File.Delete(old); } catch(IOException) { } catch(UnauthorizedAccessException) { }
                    }
                }
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
            return any;
        }
        /// A run that never started leaves nothing. The folder itself goes last, and only when it is
        /// empty: without the lock it can be another run's.
        internal void Forget() {
            RemoveTitle();
            try { if(Directory.Exists(Results)) Directory.Delete(Results,true); } catch(IOException) { } catch(UnauthorizedAccessException) { }
            Release();
            try { if(Directory.Exists(Folder)) Directory.Delete(Folder); } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }
        internal static TimeSpan Young=TimeSpan.FromMinutes(1);
        /// What earlier runs could not remove (the launcher was ended meanwhile). Not while a game
        /// runs: it may be such a run. Nor a run that another launcher holds or made this minute, nor
        /// one that has a folder or file in it that the player has chosen for the profile.
        internal static void Tidy(Install install,Profile profile) {
            try {
                string root=Root(install);
                if(!Directory.Exists(root) || Link(root)) return;
                var left=Directory.GetDirectories(root).Where(f=>RunName.IsMatch(Path.GetFileName(f)) && !Link(f) && Directory.Exists(Path.Combine(f,"title"))).ToList();
                if(left.Count==0) return;
                var running=SaveSearch.ProcessNames();
                if(Install.RuntimeProcesses.Any(running.Contains)) return;
                var chosen=new[]{ install.Data(profile), install.Full(profile.DataBeforeUse), install.ControlFile(profile), install.Logs(profile), install.Cache(profile), install.Pipelines(profile), install.Temp(profile) }
                    .Where(p=>p.Length>0).Select(SaveSearch.Final).ToList();
                foreach(string folder in left.Where(f=>DateTime.UtcNow-Directory.GetCreationTimeUtc(f)>=Young)) {
                    string real=SaveSearch.Final(folder);
                    if(chosen.Any(p=>SaveSearch.Within(p,real))) continue;
                    var run=new BenchmarkRun { Folder=folder, held=Lock(folder,FileMode.OpenOrCreate) };
                    if(run.held==null) continue;
                    try { run.KeepCrash(); run.RemoveTitle(); } finally { run.Release(); }
                }
            }
            catch(IOException) { } catch(UnauthorizedAccessException) { }
            // A path in the profile that is none: then it is not known what the player has chosen.
            catch(ArgumentException) { } catch(NotSupportedException) { }
        }

        // ---- what the runtime writes -----------------------------------------------------------

        static string Text(string file) {
            using(var stream=new FileStream(file,FileMode.Open,FileAccess.Read,FileShare.ReadWrite|FileShare.Delete)) {
                if(stream.Length>4<<20) throw new InvalidDataException("too large");
                using(var reader=new StreamReader(stream)) return reader.ReadToEnd();
            }
        }
        static JsonElement? Child(JsonElement at,string name,JsonValueKind kind) {
            return at.ValueKind==JsonValueKind.Object && at.TryGetProperty(name,out var v) && v.ValueKind==kind ? v : (JsonElement?)null;
        }
        static string Short(string s) { s=(s ?? "").Trim(); return s.Length>300 ? s.Substring(0,300)+"…" : s; }
        static string Words(JsonElement at,string name) { return Short(Child(at,name,JsonValueKind.String)?.GetString()); }
        /// Null for a figure that is missing or cannot be one: "not measured", never 0.
        static double? Figure(JsonElement? at,string name) {
            return at!=null && Child(at.Value,name,JsonValueKind.Number) is JsonElement v && v.TryGetDouble(out double n) && Double.IsFinite(n) && n>0 ? n : (double?)null;
        }

        /// The same where 0 is a figure too.
        static double? Count(JsonElement? at,string name) {
            return at!=null && Child(at.Value,name,JsonValueKind.Number) is JsonElement v && v.TryGetDouble(out double n) && Double.IsFinite(n) && n>=0 ? n : (double?)null;
        }

        internal sealed class Stage { public string Name="", Text=""; public double? Done; }
        /// Null while there is none that can be read (it is being rewritten, say).
        internal Stage ReadStage() {
            try {
                using(var doc=JsonDocument.Parse(Text(Path.Combine(Results,"status.json")))) {
                    var root=doc.RootElement;
                    if(root.ValueKind!=JsonValueKind.Object) return null;
                    var stage=new Stage { Name=Words(root,"stage"), Text=Words(root,"text") };
                    if(Child(root,"done",JsonValueKind.Number) is JsonElement done && done.TryGetDouble(out double part) && Double.IsFinite(part)) stage.Done=Math.Clamp(part,0,1);
                    return stage;
                }
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(JsonException) { } catch(InvalidOperationException) { } catch(InvalidDataException) { }
            return null;
        }

        /// The figures without a property are for the advice (Advice.cs) and not for the page: times in
        /// milliseconds, `empty` the card's idle time a frame, memory in MB.
        internal sealed class Zone {
            public string name { get; set; } public double? fps { get; set; } public double? low1 { get; set; }
            internal bool completed;
            internal double? median, worst, frames, within33, over100, empty, memory, budget, shown;
            /// New pictures of the route a second: `fps` without the frames in which the game's world stood still.
            internal double? moving;
        }
        /// As the page is sent it.
        internal sealed class Result {
            public string id { get; set; }
            public bool finished { get; set; }
            public string reason { get; set; }="";
            public string version { get; set; }="";
            public double? fps { get; set; }
            public double? low1 { get; set; }
            public double? median { get; set; }
            public double? p99 { get; set; }
            public double? frames { get; set; }
            /// Percent of the frames within 33.3 ms, and how many took longer than 50 and 100 ms.
            public double? within33 { get; set; }
            public double? over50 { get; set; }
            public double? over100 { get; set; }
            public bool generated { get; set; }
            public string generator { get; set; }="";
            public double? shown { get; set; }
            public List<Zone> zones { get; set; }=new List<Zone>();
            public string output { get; set; }="";
            public string upscaler { get; set; }="";
            public string frameGeneration { get; set; }="";
            public List<string> warnings { get; set; }=new List<string>();
            /// Not empty when the player's own folder is not as it was, or could not be looked at.
            public string saves { get; set; }="";
            /// The save it was flown from.
            public string save { get; set; }="";
            /// From the player's own save, so not to be compared with other people's; and which one.
            public bool own { get; set; }
            internal string saveId="";
            /// The run was cut short by a crash: the report's window tells of it, and no settings are advised.
            internal bool crashed;
            /// For the advice: the game ended before the last word, its limit, and the variables it had.
            internal bool provisional;
            /// The runtime's own last word is there: it was over, however the game then went away.
            internal bool over;
            internal double? cap;
            internal string rayTracing="";
            internal Dictionary<string,string> switches=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
        }
        /// How the game ended, for a run that could not say so itself. 78 is the runtime's own code for
        /// a graphics card it cannot use, -1 is what ending the process from outside leaves, and the
        /// other codes below 0 are Windows' own for a crash.
        static string Closed(int exit) {
            return exit==0 ? "The game closed" : exit==-1 ? "The game was ended" : exit<0 ? "The game crashed with code 0x"+exit.ToString("X8") :
                exit==78 ? "The game cannot use this graphics card or its driver: it closed with code 78" : "The game closed with code "+exit;
        }
        /// The result file decides, never the exit code: a game that closes in good order has not
        /// flown the route for that.
        internal Result ReadResult(int exit,bool stopped) {
            Func<string,Result> failed=why=>new Result { id=Id, reason=why };
            string file=Path.Combine(Results,"result.json");
            try {
                if(!File.Exists(file)) return failed(stopped ? "It was stopped." : Closed(exit)+" and left no result.");
                using(var doc=JsonDocument.Parse(Text(file))) {
                    var root=doc.RootElement;
                    if(Words(root,"format")!=Format) return failed("Its result file is of a kind this launcher does not know.");
                    var result=failed(Words(root,"reason"));
                    result.finished=Child(root,"finished",JsonValueKind.True)!=null; result.version=Words(root,"version");
                    result.provisional=Child(root,"provisional",JsonValueKind.True)!=null; result.over=!result.provisional;
                    if(!result.finished && result.reason.Length==0) result.reason=stopped ? "It was stopped." : "No reason was given.";
                    // Written while the run goes on, for the case that nothing comes after it.
                    if(!result.finished && Child(root,"provisional",JsonValueKind.True)!=null) result.reason=stopped ? "It was stopped." : exit==0 ? result.reason : result.reason+" "+Closed(exit)+".";
                    var game=Child(root,"game",JsonValueKind.Object);
                    result.fps=Figure(game,"fps"); result.low1=Figure(game,"low1"); result.median=Figure(game,"median_ms"); result.p99=Figure(game,"p99_ms"); result.frames=Figure(game,"frames");
                    result.within33=Count(game,"within_33ms_percent"); result.over50=Count(game,"frames_over_50ms"); result.over100=Count(game,"frames_over_100ms");
                    if(Child(root,"shown",JsonValueKind.Object) is JsonElement shown) { result.generated=true; result.generator=Words(shown,"generator"); result.shown=Figure(shown,"fps"); }
                    if(Child(root,"zones",JsonValueKind.Array) is JsonElement zones) foreach(var zone in zones.EnumerateArray().Where(z=>z.ValueKind==JsonValueKind.Object).Take(64))
                        result.zones.Add(new Zone { name=Words(zone,"name"), fps=Figure(zone,"fps"), low1=Figure(zone,"low1"),
                            completed=Child(zone,"completed",JsonValueKind.True)!=null, median=Figure(zone,"median_ms"), worst=Figure(zone,"worst_ms"), frames=Figure(zone,"frames"),
                            within33=Count(zone,"within_33ms_percent"), over100=Count(zone,"frames_over_100ms"), empty=Count(zone,"card_empty_ms"),
                            memory=Figure(zone,"card_memory_mb"), budget=Figure(zone,"card_memory_budget_mb"), shown=Figure(zone,"shown_fps"), moving=Figure(Child(zone,"camera",JsonValueKind.Object),"fps_new_pictures") });
                    if(result.finished && result.fps==null && result.low1==null && result.median==null && result.p99==null && result.zones.All(z=>z.fps==null)) { result.finished=false; result.reason="It says that it finished, but it has no figures."; }
                    if(Child(root,"settings",JsonValueKind.Object) is JsonElement used) { result.output=Words(used,"output"); result.upscaler=Words(used,"upscaler"); result.frameGeneration=Words(used,"frame_generation");
                        result.rayTracing=Words(used,"ray_tracing"); result.cap=Figure(used,"frame_rate_limit");
                        if(Child(used,"switches",JsonValueKind.Object) is JsonElement given) foreach(var one in given.EnumerateObject().Where(x=>x.Value.ValueKind==JsonValueKind.String).Take(1000)) result.switches[one.Name]=Short(one.Value.GetString());
                    }
                    if(Child(root,"warnings",JsonValueKind.Array) is JsonElement warnings)
                        result.warnings=warnings.EnumerateArray().Where(w=>w.ValueKind==JsonValueKind.String).Take(20).Select(w=>Short(w.GetString())).Where(w=>w.Length>0).ToList();
                    return result;
                }
            }
            catch(InvalidDataException) { return failed("Its result file is far too large to be one, so it was not read."); }
            catch(JsonException) { return failed("Its result file is damaged or was cut off."); }
            catch(InvalidOperationException) { return failed("Its result file is damaged or was cut off."); }
            catch(IOException) { return failed("Its result file could not be read."); }
            catch(UnauthorizedAccessException) { return failed("Its result file could not be read."); }
        }
    }

    internal sealed partial class Launcher {
        [DllImport("user32.dll",EntryPoint="IsIconic")] static extern bool WindowIsMinimized(IntPtr hwnd);
        [DllImport("user32.dll",EntryPoint="ShowWindow")] static extern bool WindowShow(IntPtr hwnd,int command);

        /// What the benchmark is based on; linked beside its button.
        internal const string BenchmarkSource="https://github.com/PoolBoyVI/rbench";
        BenchmarkRun benchmark;                 // the one running, until its result is read
        BenchmarkRun.Stage benchmarkStage;
        BenchmarkRun.Result benchmarkResult;    // of the last one this window started
        string benchmarkFolder;
        long benchmarkStopped;                  // when Stop was pressed; 0: it was not
        internal static TimeSpan BenchmarkPatience=TimeSpan.FromSeconds(20);
        long benchmarkOver;                     // when the run was seen to be over; 0: not yet
        /// The game closes itself then. One that is still there after this is ended.
        internal static TimeSpan BenchmarkClosing=TimeSpan.FromMinutes(1);
        /// The tests put a harmless program in the game's place here.
        internal static Func<ProcessStartInfo,ProcessStartInfo> BenchmarkProgram=start=>start;
        internal Process BenchmarkProcess { get { return benchmark==null ? null : child; } }

        /// The one way to a run, whatever asks for it. `mine`: the player chose his own save for this run;
        /// without that there is none until the save was downloaded.
        void StartBenchmark(bool mine) {
            Apply(()=> {
                if(Running || benchmark!=null) throw new InvalidOperationException("Close the game first.");
                if(!BenchmarkRun.Available(install)) throw new InvalidOperationException("The benchmark's files are not in this Liveleek.");
                if(saveJob!=null) throw new InvalidOperationException(SaveWait);
                string missing=mine ? null : BenchmarkSave.Refusal(install);
                if(missing!=null) throw new InvalidOperationException(missing);
                SaveSearch.RefuseRunning();
                RefuseBrokenSaves();
                string failure=install.Check(profile);
                if(failure!=null) throw new InvalidOperationException(failure);
                var used=AdviceStart(); string last=benchmarkFolder;
                BenchmarkRun.Tidy(install,profile);
                var run=BenchmarkRun.Prepare(install,profile,SavesTitle(),mine);
                try {
                    install.PlaceCompatRuntime();
                    modsNote=null;
                    var start=BenchmarkProgram(run.Start(install,profile));
                    benchmarkStopped=0; benchmarkOver=0; benchmarkStage=null;
                    // Named first: the crash report's note of the run goes by it (CrashStarted).
                    benchmarkFolder=run.Results;
                    // Again: the copy can take a while, and a game may have been started meanwhile.
                    SaveSearch.RefuseRunning();
                    StartGame(start,"liveleek-benchmark-",code=>FinishBenchmark(run,code,used));
                    // Only now: a start that failed leaves the last result, its advice and its folder.
                    benchmark=run; benchmarkResult=null; AdviceStarted();
                } catch { benchmarkFolder=last; run.Forget(); throw; }
                webMinimizeRequested=true;
            });
        }
        /// Runs on a thread of its own as soon as the game has closed; what it returns runs on the window's.
        Action FinishBenchmark(BenchmarkRun run,int code,AdviceCase used) {
            bool stopped=Interlocked.Read(ref benchmarkStopped)!=0; var result=run.ReadResult(code,stopped);
            // Also with a last word: a lost graphics card is told in the result before the game goes. -1
            // is a game that was ended from outside, by BenchmarkTick too.
            result.crashed=!result.finished && !stopped && code!=0 && code!=-1;
            result.save=run.Save; result.own=run.Own; result.saveId=run.SaveId; result.saves=run.PlayerChange(); result.warnings.InsertRange(0,run.Notes);
            if(run.KeepCrash() && !result.finished) result.warnings.Add("What the game wrote about its crash is in the results folder.");
            run.RemoveTitle(); run.Release();
            var flown=AdviceRun.From(used,result);
            return ()=> {
                benchmark=null; benchmarkStage=null; benchmarkResult=result; adviceNow=flown;
                activityText=!result.finished ? "The benchmark did not finish. "+result.reason : "Benchmark finished"+
                    (result.fps==null ? "." : ": "+result.fps.Value.ToString("0.0",System.Globalization.CultureInfo.InvariantCulture)+" frames per second.");
                if(WebWindowHandle!=IntPtr.Zero && WindowIsMinimized(WebWindowHandle)) WindowShow(WebWindowHandle,9);
            };
        }
        void StopBenchmark() {
            Apply(()=> {
                if(benchmark==null || !Running) return;
                Interlocked.CompareExchange(ref benchmarkStopped,Environment.TickCount64,0);
                BenchmarkTick();
            });
        }
        /// Twice a second. After Stop the game is asked to close, again once it has a window. It is ended
        /// only when it has not closed in time, after Stop or after the end of the run, and only the
        /// process that was started here.
        void BenchmarkTick() {
            if(benchmark==null || !Running) return;
            try {
                if(benchmarkStopped==0) {
                    if(benchmarkOver==0 && benchmark.ReadStage()?.Name is "finished" or "stopped") benchmarkOver=Environment.TickCount64;
                    if(benchmarkOver!=0 && Environment.TickCount64-benchmarkOver>=(long)BenchmarkClosing.TotalMilliseconds) child.Kill();
                    return;
                }
                if(Environment.TickCount64-benchmarkStopped>=(long)BenchmarkPatience.TotalMilliseconds) { child.Kill(); return; }
                child.Refresh(); child.CloseMainWindow();
            } catch(InvalidOperationException) { } catch(System.ComponentModel.Win32Exception) { }
        }
        void WebBenchmark(JsonElement request) {
            string action=request.GetProperty("action").GetString();
            // The result comes up on whatever page is open, with its advice; its folder and the link to rbench can be opened from there.
            if(page!="Play" && action!="folder" && action!="source" && action!="save-page" && !action.StartsWith("advice-",StringComparison.Ordinal)) throw new InvalidOperationException("Open Play first.");
            switch(action) {
                case "start": StartBenchmark(false); break;
                case "start-own": StartBenchmark(true); break;
                case "download": SaveDownload(); break;
                case "cancel": SaveCancel(); break;
                case "remove": SaveRemove(); break;
                case "save-page": Apply(()=>Process.Start(new ProcessStartInfo(BenchmarkSave.Pin.Page) { UseShellExecute=true })?.Dispose()); break;
                case "stop": StopBenchmark(); break;
                case "folder": Apply(()=> {
                    if(benchmarkFolder==null || !Directory.Exists(benchmarkFolder)) throw new InvalidOperationException("The results folder is not there any more.");
                    Process.Start("explorer.exe",Install.Quote(benchmarkFolder));
                }); break;
                case "advice-use": AdviceUse(request); AdviceShown(); break;
                case "advice-keep": AdviceKeep(request); break;
                case "advice-undo": AdviceUndo(); AdviceShown(); break;
                case "source": Apply(()=>Process.Start(new ProcessStartInfo(BenchmarkSource) { UseShellExecute=true })?.Dispose()); break;
                default: throw new ArgumentException("Unknown benchmark action.");
            }
        }
        /// For the preview pictures.
        internal void ShowBenchmark(BenchmarkRun run,BenchmarkRun.Result result) { benchmark=run; benchmarkStage=null; benchmarkResult=result; }
        object BenchmarkView() {
            bool active=benchmark!=null, available=BenchmarkRun.Available(install);
            if(active) benchmarkStage=benchmark.ReadStage() ?? benchmarkStage;
            return new { available, active, save=active ? null : SaveView(), stopping=active && benchmarkStopped!=0,
                stage=active ? benchmarkStage?.Name : null, text=active ? benchmarkStage?.Text : null, done=active ? benchmarkStage?.Done : null, result=active ? null : benchmarkResult,
                advice=active ? null : AdviceView(), compare=active ? null : CompareView(), undo=active ? null : AdviceStill() };
        }
    }
}
