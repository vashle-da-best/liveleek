using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;

namespace Liveleek {
    /// One file on the internet, known to the byte: where it is, what it must be, and what is in it.
    internal sealed class BenchmarkPin {
        internal string Url, Page, Title, Sha256;
        internal int Bytes;
        /// When it was saved, as its own header says.
        internal DateTime Saved;
        internal string[] Hosts;
        internal (string Name,int Size,string Sha256)[] Files;
    }

    /// The save the benchmark is flown from. It is not part of Liveleek: it belongs to a repository of
    /// its own (PoolBoyVI/rbench-save) that gives no licence, so it is fetched from there, and only when
    /// the player presses the button for it. rbench fetches the same file in the same way.
    ///
    /// Below <install>\benchmark (which an update of Liveleek does not touch) are
    ///   rbench-save-1\             the files as they were in the zip. Written once, only read after that.
    ///   rbench-save-work-<guid>\   while it is being made or removed. Never read; swept away later.
    ///   rbench-save-kept-<time>\   one that was removed or replaced after somebody had made saves of his
    ///                              own in it (it is laid out as a data folder). Liveleek never deletes it.
    ///   rbench-save.lock           held by the launcher that is changing it.
    /// Everything happens in the work folder, and one move of a folder makes it count. So whatever
    /// ends the launcher, the save is there whole or it is not there. Nothing here is called `data`:
    /// the search for other builds' saves would offer it.
    internal static class BenchmarkSave {
        const string Service="7952987A/saves/0009000000000001/00000000-0000-0000-0000-00007952987a/";
        internal static readonly BenchmarkPin Rbench=new BenchmarkPin {
            Url="https://github.com/PoolBoyVI/rbench-save/raw/1b26ad8332cede88197544da6df92aef2b90735c/benchmark-save-1.zip",
            Page="https://github.com/PoolBoyVI/rbench-save/tree/1b26ad8332cede88197544da6df92aef2b90735c",
            Title="Gone Fishing", Saved=new DateTime(2026,12,18,0,38,56,DateTimeKind.Utc), Bytes=284663, Sha256="fb37d91a51765678462d709eb576948c9559df99da6b5b15a88090f254b4418f",
            Hosts=new[]{ "github.com","raw.githubusercontent.com" },
            Files=new[]{
                ("save.json",2199,"deaf91e7f68ca081e569e5952b9631137e00df75d9bb73ec7514df08bb2cfbbb"),
                (Service+"Player~333dc56ddffd8ea0/v4/0",2012,"d68733ca0ae97f17aeeec2b69e50837b20c7e4450ca84907349b24060d4479d6"),
                (Service+"Player~333dc56ddffd8ea0/v4/1",296,"a2d0010302bccb7fa8f9f498fd4fd14851004dd26607671e09595dd405db8152"),
                (Service+"Player~333dc56ddffd8ea0/v4/blobs",4,"26b25d457597a7b0463f9620f666dd10aa2c4373a505967c7c8d70922a2d6ece"),
                (Service+"Player~333dc56ddffd8ea0/v4/manifest",58,"2f5cdc29ceeb2a1c87503eef5969a59f4440eaa919fae0d15daefc5e3145b0cc"),
                (Service+"SARC0000~f3a9b4e1a0576c96/v1/0",281392,"fd346d43e9a76a7fad18eadeaf722fc6a699732934a506eacb7957f1bd8659a9"),
                (Service+"SARC0000~f3a9b4e1a0576c96/v1/1",296,"e028cd1b60c3c8f32ae7a218ec3e44d4b5a5b1d0a92c3eadc222ed88df86ac52"),
                (Service+"SARC0000~f3a9b4e1a0576c96/v1/blobs",4,"26b25d457597a7b0463f9620f666dd10aa2c4373a505967c7c8d70922a2d6ece"),
                (Service+"SARC0000~f3a9b4e1a0576c96/v1/manifest",62,"05728aa92e5f19d8c70f6e00db235b7ef5c5e41cc6d4f67288723b68a495c783") }
        };
        // The tests put a made-up save, a made-up network and a break at each step here.
        internal static BenchmarkPin Pin=Rbench;
        internal static Func<HttpMessageHandler> Network=Real;
        internal static Action<string> Step;
        /// For the whole download, also over a slow line.
        internal static TimeSpan Patience=TimeSpan.FromMinutes(2);

        /// Redirects are followed by hand, so that each address is looked at first.
        internal static HttpMessageHandler Real() {
            return new SocketsHttpHandler { AllowAutoRedirect=false, UseCookies=false, AutomaticDecompression=DecompressionMethods.None, ConnectTimeout=TimeSpan.FromSeconds(20) };
        }
        static readonly Regex WorkName=new Regex(@"^rbench-save-work-[0-9a-f]{32}\z");
        internal static string Place(Install install) { return Path.Combine(BenchmarkRun.Root(install),Stored); }
        const string Stored="rbench-save-1", KeptName="rbench-save-kept-";
        internal static string Size { get { return Math.Max(1,(Pin.Bytes+512)/1024)+" KB"; } }
        /// Whether a folder is the stored save or lies in it, also through a link. That of another
        /// Liveleek on this PC counts too: it is nobody's progress, and that launcher may remove it.
        internal static bool Holds(Install install,string folder) {
            string real=SaveSearch.Final(folder);
            return SaveSearch.Within(real,SaveSearch.Final(Place(install))) || (real+"\\").Contains("\\benchmark\\"+Stored+"\\",StringComparison.OrdinalIgnoreCase);
        }
        /// Where saves are that were made in the stored one's folder, the last such; null when there are none.
        internal static string Kept(Install install) {
            try {
                string root=BenchmarkRun.Root(install);
                return !Directory.Exists(root) || Link(root) ? null : Directory.GetDirectories(root,KeptName+"*").OrderBy(f=>f,StringComparer.Ordinal).LastOrDefault();
            } catch(Exception e) when(Disk(e)) { return null; }
        }

        static bool Disk(Exception e) { return e is IOException || e is UnauthorizedAccessException; }
        static bool Link(string path) { return (File.GetAttributes(path) & FileAttributes.ReparsePoint)!=0; }
        internal static string At(string folder,string name) { return Path.Combine(folder,name.Replace('/','\\')); }

        // ---- is it there ---------------------------------------------------------------------

        internal enum State { None, Ready, Damaged, Unread }
        /// Every file that belongs to it, byte for byte, with no link on the way. Others are not looked
        /// at: nothing but these is ever copied.
        internal static State Check(string folder,Func<string,bool> which=null) {
            try {
                var dirs=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach(var file in Pin.Files.Where(f=>which==null || which(f.Name))) {
                    string at=folder;
                    foreach(string part in file.Name.Split('/')) {
                        if(dirs.Add(at) && Link(at)) return State.Damaged;
                        at=Path.Combine(at,part);
                    }
                    if((File.GetAttributes(at) & (FileAttributes.ReparsePoint|FileAttributes.Directory))!=0) return State.Damaged;
                    using(var input=new FileStream(at,FileMode.Open,FileAccess.Read,FileShare.Read|FileShare.Delete))
                        if(input.Length!=file.Size || PackageUpdate.Hash(input)!=file.Sha256) return State.Damaged;
                }
                return State.Ready;
            } catch(FileNotFoundException) { return State.Damaged; } catch(DirectoryNotFoundException) { return State.Damaged; }
            catch(Exception e) when(Disk(e)) { return State.Unread; }
        }
        // The page asks more than once a second: the files are read again only when a size or a time has
        // changed. Before a run they are always read.
        static readonly object gate=new object();
        static string knownAs; static State known;
        internal static State Look(Install install,bool read=false) {
            string place=Place(install);
            if(!Directory.Exists(place)) return File.Exists(place) ? State.Damaged : State.None;
            string stamp=place+"|"+Pin.Sha256+"|"+String.Join("|",Pin.Files.Select(f=>new FileInfo(At(place,f.Name))).Select(f=>f.Exists ? f.Length+"*"+f.LastWriteTimeUtc.Ticks : "-"));
            lock(gate) if(!read && stamp==knownAs) return known;
            var now=Check(place);
            // One that is held just now is asked for again the next time.
            lock(gate) if(now==State.Unread) knownAs=null; else { knownAs=stamp; known=now; }
            return now;
        }
        internal const string NotYet="Download the benchmark first.";
        internal const string Broken="The downloaded save is damaged or was changed. Download it again.";
        internal const string Held="The downloaded save could not be read just now. Close any program that uses it, then try again.";
        /// Why no run can start from it, read from the disk now; null when one can.
        internal static string Refusal(Install install) {
            var state=Look(install,true);
            return state==State.Ready ? null : state==State.None ? NotYet : state==State.Damaged ? Broken : Held;
        }

        // ---- fetching it ---------------------------------------------------------------------

        static bool Allowed(Uri at) { return at.IsAbsoluteUri && at.Scheme=="https" && at.IsDefaultPort && at.UserInfo.Length==0 && Pin.Hosts.Contains(at.Host,StringComparer.OrdinalIgnoreCase); }
        const string Nothing=" Nothing was installed.";
        internal const string Changed="The file on GitHub is not the one Liveleek knows."+Nothing;
        /// The zip, or an error in words. Exactly the bytes that are expected, or none.
        static byte[] Download(Action<int> done,CancellationToken cancel) {
            using(var stop=CancellationTokenSource.CreateLinkedTokenSource(cancel))
            using(var client=new HttpClient(Network()) { Timeout=Timeout.InfiniteTimeSpan }) {
                stop.CancelAfter(Patience);
                // A generic client name only: nothing about the player or the PC.
                client.DefaultRequestHeaders.UserAgent.ParseAdd("Liveleek-Launcher");
                try {
                    var at=new Uri(Pin.Url);
                    for(int hop=0;;hop++) {
                        if(hop>3 || !Allowed(at)) throw new InvalidDataException("GitHub pointed to an address that Liveleek does not use for this."+Nothing);
                        using(var response=client.SendAsync(new HttpRequestMessage(HttpMethod.Get,at),HttpCompletionOption.ResponseHeadersRead,stop.Token).GetAwaiter().GetResult()) {
                            int code=(int)response.StatusCode;
                            if(code==301 || code==302 || code==303 || code==307 || code==308) {
                                if(response.Headers.Location==null) throw new InvalidDataException(Changed);
                                at=new Uri(at,response.Headers.Location); continue;
                            }
                            if(code==404 || code==410) throw new InvalidDataException("The file is no longer on GitHub."+Nothing);
                            if(code!=200) throw new IOException("GitHub answered with code "+code+". Try again later."+Nothing);
                            if((response.Content.Headers.ContentLength ?? Pin.Bytes)!=Pin.Bytes) throw new InvalidDataException(Changed);
                            // One more than expected, to see that there is no more.
                            var all=new byte[Pin.Bytes+1]; int got=0, n;
                            using(var input=response.Content.ReadAsStream(stop.Token))
                                while(got<all.Length && (n=input.ReadAsync(all,got,Math.Min(1<<14,all.Length-got),stop.Token).GetAwaiter().GetResult())>0) { got+=n; done(Math.Min(got,Pin.Bytes)); }
                            if(got<Pin.Bytes) throw new IOException(BrokeOff);
                            if(got>Pin.Bytes) throw new InvalidDataException(Changed);
                            Array.Resize(ref all,got);
                            using(var zip=new MemoryStream(all,false)) if(PackageUpdate.Hash(zip)!=Pin.Sha256) throw new InvalidDataException(Changed);
                            return all;
                        }
                    }
                }
                catch(OperationCanceledException) when(!cancel.IsCancellationRequested) { throw new IOException("GitHub took too long to answer. Try again later."+Nothing); }
                catch(UriFormatException) { throw new InvalidDataException(Changed); }
                catch(HttpRequestException e) { cancel.ThrowIfCancellationRequested(); throw new IOException("GitHub could not be reached. Check your internet connection, then try again."+Nothing,e); }
                // The line went in the middle of it.
                catch(IOException e) when(!e.Message.EndsWith(Nothing,StringComparison.Ordinal)) { cancel.ThrowIfCancellationRequested(); throw new IOException(BrokeOff,e); }
            }
        }
        const string BrokeOff="The download broke off. Try again."+Nothing;
        /// Exactly the entries that are expected: each once, an ordinary file, of its size and hash.
        static void Unpack(byte[] zip,string into) {
            var wanted=Pin.Files.ToDictionary(f=>f.Name,StringComparer.Ordinal);
            using(var archive=new ZipArchive(new MemoryStream(zip,false),ZipArchiveMode.Read)) {
                if(archive.Entries.Count!=wanted.Count) throw new InvalidDataException(Changed);
                foreach(var entry in archive.Entries) {
                    int kind=(entry.ExternalAttributes>>16) & 0xF000;
                    if(!wanted.Remove(entry.FullName,out var file) || !ModPaths.Safe(entry.FullName) || kind!=0 && kind!=0x8000 || entry.Length!=file.Size) throw new InvalidDataException(Changed);
                    var bytes=new byte[file.Size+1]; int got=0, n;
                    using(var input=entry.Open()) while(got<bytes.Length && (n=input.Read(bytes,got,bytes.Length-got))>0) got+=n;
                    if(got!=file.Size) throw new InvalidDataException(Changed);
                    using(var part=new MemoryStream(bytes,0,got,false)) if(PackageUpdate.Hash(part)!=file.Sha256) throw new InvalidDataException(Changed);
                    string to=At(into,entry.FullName); Directory.CreateDirectory(Path.GetDirectoryName(to));
                    using(var output=new FileStream(to,FileMode.CreateNew,FileAccess.Write,FileShare.None)) { output.Write(bytes,0,got); output.Flush(true); }
                    Step?.Invoke("unpacked "+entry.FullName);
                }
            }
        }
        /// Read as any other save is: the runtime would open both, and it is the one with that name.
        static bool Opens(string folder) {
            var there=Containers(folder);
            return there.Count==2 && there.All(s=>s!=null && s.Loads && !s.Unread && !s.OldLayout) && there.Any(s=>s.Container=="Player") &&
                there.Any(s=>s.Container.StartsWith("SARC",StringComparison.Ordinal) && !s.Auto && s.Label==Pin.Title && s.SavedUtc==Pin.Saved);
        }
        static List<SaveSlot> Containers(string folder) {
            return Pin.Files.Where(f=>f.Name.Contains('~')).Select(f=>Path.GetDirectoryName(Path.GetDirectoryName(At(folder,f.Name)))).Distinct().Where(Directory.Exists).Select(SaveSearch.ReadContainer).ToList();
        }
        /// Every file below a folder. A link is not looked through: only the link itself would go.
        /// (A file that a cloud drive keeps is no link, though Windows may mark it as one.)
        static IEnumerable<string> Below(DirectoryInfo folder) {
            foreach(var entry in folder.EnumerateFileSystemInfos()) {
                if((entry.Attributes & FileAttributes.ReparsePoint)!=0 && entry.LinkTarget!=null) continue;
                if(entry is DirectoryInfo inner) foreach(string file in Below(inner)) yield return file; else yield return entry.FullName;
            }
        }
        /// Something in it that the download did not bring: somebody played from it, or put saves of his
        /// own there. The runtime writes every save as a new version with a new number, so the names
        /// tell. Only a save that was deleted and made anew can have the same ones, and has another time.
        static bool Foreign(string folder) {
            if(!Directory.Exists(folder) || Link(folder)) return false;
            var ours=new HashSet<string>(Pin.Files.Select(f=>At(folder,f.Name)),StringComparer.OrdinalIgnoreCase);
            return Below(new DirectoryInfo(folder)).Any(f=>!ours.Contains(f)) || Containers(folder).Any(s=>s!=null && (s.Unread || s.SavedUtc!=null && s.SavedUtc!=Pin.Saved));
        }

        /// Null when another launcher is changing it.
        static FileStream Alone(string root) {
            for(int again=5;;again--) {
                try {
                    // It is deleted when it is let go: through a link that would be another file.
                    string file=Path.Combine(root,"rbench-save.lock"); var there=new FileInfo(file);
                    if(there.Exists && (there.Attributes & FileAttributes.ReparsePoint)!=0) throw new IOException("rbench-save.lock in the benchmark folder is a link. Remove it and try again.");
                    if(there.Exists && there.IsReadOnly) there.IsReadOnly=false;
                    return new FileStream(file,FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None,1,FileOptions.DeleteOnClose);
                }
                // Held; and for a moment "not allowed" while Windows removes the last one's.
                catch(IOException e) when((e.HResult & 0xFFFF)==32) { return null; }
                catch(UnauthorizedAccessException) when(again>0) { Thread.Sleep(50); }
            }
        }
        const string Busy="Another Liveleek window is downloading or removing it. Wait for that, then try again.";
        /// A virus scanner may look at new files for a moment.
        static void Move(string from,string to) {
            for(int again=20;;again--) {
                try { if(File.Exists(from)) File.Move(from,to); else Directory.Move(from,to); return; }
                catch(Exception e) when(Disk(e) && again>0) { Thread.Sleep(100); }
            }
        }
        /// Never fatal: nothing reads a work folder, and the next change or start sweeps it away.
        static void Scrap(string work) {
            for(int again=5;Directory.Exists(work);again--) {
                try { Directory.Delete(work,true); return; }
                catch(Exception e) when(Disk(e)) { if(again==0) return; if(e is UnauthorizedAccessException) BenchmarkRun.Writable(work); Thread.Sleep(100); }
            }
        }
        /// The end of a work folder. Before it goes, what is not from the download is taken out of it;
        /// while that cannot be done, or not be told, the folder stays and the next start tries again.
        static void Clear(string root,string work) {
            string old=Path.Combine(work,"old");
            try {
                if(Foreign(old)) {
                    string name=Path.Combine(root,KeptName+DateTime.Now.ToString("yyyyMMdd-HHmmss")), kept=name;
                    for(int n=2;Directory.Exists(kept) || File.Exists(kept);n++) kept=name+"-"+n;
                    Move(old,kept);
                }
            } catch(Exception e) when(Disk(e)) { return; }
            Scrap(work);
        }
        static void Sweep(string root) { foreach(string left in Directory.GetDirectories(root).Where(f=>WorkName.IsMatch(Path.GetFileName(f)))) Clear(root,left); }
        static string Work(string root) { return Path.Combine(root,"rbench-save-work-"+Guid.NewGuid().ToString("N")); }
        /// At a start of the launcher: what one that was ended meanwhile left behind.
        internal static void Tidy(Install install) {
            try {
                string root=BenchmarkRun.Root(install);
                if(!Directory.Exists(root) || Link(root) || !Directory.GetDirectories(root).Any(f=>WorkName.IsMatch(Path.GetFileName(f)))) return;
                using(var alone=Alone(root)) if(alone!=null) Sweep(root);
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }
        static string Home(Install install) {
            string root=BenchmarkRun.Root(install); Directory.CreateDirectory(root);
            if(Link(root)) throw new InvalidOperationException("The benchmark folder is a link. Remove it and try again.");
            return root;
        }

        /// Fetches it, checks it and puts it in place. After any error it is as it was before. One that is
        /// in the way is deleted, but for saves that somebody made in it (Kept).
        internal static void Fetch(Install install,Action<int> done,CancellationToken cancel) {
            try {
                string root=Home(install), place=Place(install), work=Work(root), fresh=Path.Combine(work,"new");
                using(var alone=Alone(root)) {
                    if(alone==null) throw new InvalidOperationException(Busy);
                    Sweep(root);
                    var state=Look(install,true);
                    if(state==State.Ready) return;
                    // It is there, and may be whole: no reason to fetch it again.
                    if(state==State.Unread) throw new InvalidOperationException(Held);
                    var zip=Download(done,cancel); string old=Path.Combine(work,"old");
                    try {
                        Directory.CreateDirectory(fresh); Step?.Invoke("made");
                        Unpack(zip,fresh);
                        if(Check(fresh)!=State.Ready || !Opens(fresh)) throw new InvalidDataException("The downloaded save cannot be read."+Nothing);
                        Step?.Invoke("checked"); cancel.ThrowIfCancellationRequested();
                        // Only a damaged one can be there now.
                        if(Directory.Exists(place) || File.Exists(place)) { Move(place,old); Step?.Invoke("old away"); }
                        Move(fresh,place); Step?.Invoke("placed");
                    } finally {
                        // It did not get as far as that: what was there goes back.
                        try { if(!Directory.Exists(place) && !File.Exists(place) && (Directory.Exists(old) || File.Exists(old))) Move(old,place); } catch(Exception e) when(Disk(e)) { }
                        Clear(root,work);
                    }
                }
            }
            catch(InvalidDataException e) when(!e.Message.EndsWith(Nothing,StringComparison.Ordinal)) { throw new InvalidDataException(Changed,e); }
            // The disk's own words: full, read-only, not allowed.
            catch(Exception e) when(Disk(e) && !e.Message.EndsWith(Nothing,StringComparison.Ordinal)) { throw new IOException("The save could not be stored: "+e.Message.TrimEnd('.')+"."+Nothing,e); }
        }
        /// Gone in one step too, so that no half of it is left to be taken for the save. Saves that
        /// somebody made in it are kept (Kept).
        internal static void Remove(Install install) {
            string root=Home(install), place=Place(install), work=Work(root);
            using(var alone=Alone(root)) {
                if(alone==null) throw new InvalidOperationException(Busy);
                Sweep(root);
                if(!Directory.Exists(place)) throw new InvalidOperationException("The download is not there any more.");
                try { Directory.CreateDirectory(work); Step?.Invoke("made"); Move(place,Path.Combine(work,"old")); Step?.Invoke("old away"); }
                catch(Exception e) when(Disk(e)) { throw new IOException("The download could not be removed. Close any program that uses it, then try again.",e); }
                finally { Clear(root,work); }
            }
        }
        /// The files a run is given, by their names below its title\.
        internal static bool Flown(string name) { return name.Contains('/'); }
        internal static IEnumerable<string> ForRun { get { return Pin.Files.Select(f=>f.Name).Where(Flown); } }
    }

    internal sealed partial class Launcher {
        sealed class SaveJob { internal readonly CancellationTokenSource Stop=new CancellationTokenSource(); internal volatile int Done; }
        // Written by the download's own thread too.
        volatile SaveJob saveJob;
        volatile string saveProblem;
        void RefuseSaveChange() {
            if(Running || benchmark!=null) throw new InvalidOperationException("Close the game first.");
            if(saveJob!=null) throw new InvalidOperationException(SaveWait);
        }
        const string SaveWait="Wait until the download has ended, or cancel it.";
        void SaveDownload() {
            Apply(()=> {
                RefuseSaveChange();
                if(!BenchmarkRun.Available(install)) throw new InvalidOperationException("The benchmark's files are not in this Liveleek.");
                var job=new SaveJob(); saveProblem=null; saveJob=job; message.Text="Downloading the benchmark's save.";
                Task.Run(()=> {
                    string said, problem=null;
                    try { BenchmarkSave.Fetch(install,n=>job.Done=n,job.Stop.Token); said="The benchmark is ready."; }
                    catch(OperationCanceledException) { said="The download was cancelled. Nothing was installed."; }
                    // (That it is held is seen anew at each look.) The page says the reason beside the button; said here too, it would be read out twice.
                    catch(Exception error) { problem=error.Message==BenchmarkSave.Held ? null : error.Message; said="The benchmark's save was not downloaded."; }
                    saveProblem=problem; saveJob=null;
                    try { if(!IsDisposed && IsHandleCreated) BeginInvoke(new Action(()=>{ message.Text=said; Push(); })); } catch(InvalidOperationException) { }
                });
            });
        }
        void SaveCancel() { Apply(()=>saveJob?.Stop.Cancel()); }
        void SaveRemove() {
            Apply(()=> { RefuseSaveChange(); BenchmarkSave.Remove(install); saveProblem=null; message.Text="The download was removed."; });
        }
        object SaveView() {
            var job=saveJob; var state=job!=null ? BenchmarkSave.State.None : BenchmarkSave.Look(install);
            return new {
                state=job!=null ? "downloading" : state==BenchmarkSave.State.Ready ? "ready" : state==BenchmarkSave.State.Unread ? "held" : "none", size=BenchmarkSave.Size, title=BenchmarkSave.Pin.Title,
                // Without the game's own settings no run can start: said before the download, not after it.
                settings=Running || BenchmarkRun.SettingsThere(install,profile,SavesTitle()), kept=BenchmarkSave.Kept(install),
                percent=job==null ? 0 : (int)(100L*job.Done/BenchmarkSave.Pin.Bytes),
                problem=job!=null || state==BenchmarkSave.State.Ready ? null : state==BenchmarkSave.State.Unread ? BenchmarkSave.Held : saveProblem ?? (state==BenchmarkSave.State.Damaged ? BenchmarkSave.Broken : null)
            };
        }
    }
}
