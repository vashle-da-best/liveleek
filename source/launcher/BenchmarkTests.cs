using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Windows.Forms;

namespace Liveleek {
    // The benchmark button without a game: made-up saves in a scratch folder, result files written
    // by the test, and Windows' own ping.exe or cmd.exe standing where the game would.
    internal static class BenchmarkTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Benchmark: "+message); }
        const string Whole="{\"format\":\"liveleek-benchmark-1\",\"finished\":true,\"reason\":\"\",\"version\":\"1.3.58.ribbit\",\"game\":{\"fps\":24.61,\"low1\":17.2,\"median_ms\":40.4,\"p99_ms\":58.9,\"frames\":4210},"+
            "\"shown\":{\"generator\":\"dlss\",\"fps\":96.4},\"zones\":[{\"name\":\"Ocean Beach\",\"fps\":26.1,\"low1\":19.0},{\"name\":\"Swamp\",\"fps\":0.0}],\"settings\":{\"output\":\"3440x1440\",\"upscaler\":\"dlss\",\"frame_generation\":\"4x\"},\"warnings\":[\"On battery\"],\"later\":{\"x\":1}}";

        /// Made-up saves as a player has them: an autosave (the newest), two saves by hand, the
        /// Player record, the game's settings, and a container the benchmark has no use for.
        internal static void Player(Install install,Profile profile,DateTime day) {
            string data=install.Data(profile), title=Path.Combine(data,SaveSearch.Title);
            SaveSamples.Build(data,SaveSearch.Title,day,("Harbour Run",52.0),("Night Shift",41.0),("First Light",4.0));
            foreach(string name in new[]{ "Player","SettingsProfileSettings","Gallery" }) SaveSamples.Write(title,name,1,Encoding.ASCII.GetBytes("inert "+name));
            File.WriteAllText(Path.Combine(title,"settings.ini"),"[Game]\r\nLARP_LANGUAGE = en\r\n");
            File.WriteAllText(install.ControlFile(profile),"[mouse]\r\nx=1\r\n");
        }
        internal static void Files(Install install) { Install.Write(Path.Combine(install.Root,"assets","benchmark","benchmark.json"),"{}"); }

        /// A made-up install with saves, for what needs no window.
        internal sealed class Place {
            internal readonly string At, Title, Service, Runs; internal readonly Install Install; internal readonly Profile Profile;
            internal static readonly DateTime Day=new DateTime(2026,12,20,18,30,0,DateTimeKind.Utc);
            internal Place(string root,string name) {
                At=Path.Combine(root,name); Install=new Install(Path.Combine(At,"Liveleek"));
                Directory.CreateDirectory(Install.Shaders); File.WriteAllText(Install.Runtime,"inert"); File.WriteAllText(Path.Combine(Install.Shaders,"t.dxil"),"inert");
                Profile=new Profile { Game=Path.Combine(At,"game") }; Directory.CreateDirectory(Profile.Game); File.WriteAllText(Install.GameExe(Profile),"inert");
                File.WriteAllText(Path.Combine(Profile.Game,"MicrosoftGame.config"),"<Game><TitleId>"+SaveSearch.Title+"</TitleId></Game>");
                Title=Path.Combine(Install.Data(Profile),SaveSearch.Title); Service=Path.Combine(Title,"saves",SaveSearch.User,SaveSamples.Service); Runs=BenchmarkRun.Root(Install);
                Player(Install,Profile,Day);
            }
            internal string Container(string name) { return Path.Combine(Service,SaveSearch.ContainerFolder(name)); }
            internal string Blob(string name) { return Directory.GetFiles(Container(name),"0",SearchOption.AllDirectories).Single(); }
            internal BenchmarkRun Prepare() { return BenchmarkRun.Prepare(Install,Profile,SaveSearch.Title,true); }
            /// What a start says that must not be made; nothing may be left of it.
            internal string Refused(string what) {
                try { Prepare().Forget(); }
                catch(Exception e) when(e is IOException || e is InvalidOperationException) {
                    Require(!Directory.Exists(Runs) || Directory.GetFileSystemEntries(Runs).Length==0,what+": something was left"); return e.Message;
                }
                throw new Exception("Benchmark: "+what+" was accepted.");
            }
            /// A run as a launcher that was ended leaves it.
            internal string Left(string name) { string f=Path.Combine(Runs,name); Install.Write(Path.Combine(f,"title",SaveSearch.Title,"save"),"x"); Install.Write(Path.Combine(f,"results","result.json"),"{}"); return f; }
            internal void Tidy() { BenchmarkRun.Tidy(Install,Profile); }
        }
        static bool Titled(string run) { return Directory.Exists(Path.Combine(run,"title")); }

        // ---- what an independent check of 1.3.58 found, one made-up case for each -------------------
        internal static readonly (string Name,Action<string> Run)[] Faults={
            ("two-at-once",TwoAtOnce), ("folder-in-use",FolderInUse), ("held-run",HeldRun), ("cut-copy",CutCopy), ("all-settings",AllSettings),
            ("crash-kept",CrashKept), ("moved-saves",MovedSaves), ("held-save",HeldSave), ("shut-folder",ShutFolder), ("no-record",NoRecord),
            ("read-only",ReadOnlyLeft), ("folder-gone",FolderGone), ("odd-results",OddResults), ("far-down",FarDown)
        };
        /// Every launcher gets a folder of its own, and one that gives up takes nothing of another's.
        static void TwoAtOnce(string root) {
            var p=new Place(root,"p");
            for(int round=0;round<4;round++) {
                var runs=new BenchmarkRun[4]; var errors=new List<string>(); var gate=new Barrier(runs.Length);
                var threads=Enumerable.Range(0,runs.Length).Select(i=>new Thread(()=>{ gate.SignalAndWait(); try { runs[i]=p.Prepare(); } catch(Exception e) { lock(errors) errors.Add(e.Message); } })).ToList();
                threads.ForEach(t=>t.Start()); threads.ForEach(t=>t.Join());
                Require(errors.Count==0 && runs.Select(r=>r.Folder).Distinct().Count()==runs.Length && runs.All(r=>r.Whole()),"starts at the same moment share a folder: "+String.Join(" | ",errors));
                runs[0].Forget(); Require(!Directory.Exists(runs[0].Folder) && runs.Skip(1).All(r=>r.Whole()),"a run that was given up took files of another");
                foreach(var r in runs.Skip(1)) r.Forget();
            }
            Require(Directory.GetFileSystemEntries(p.Runs).Length==0,"runs that were given up left something");
        }
        /// A run's folder that the player has chosen for his saves stays, however it is written.
        static void FolderInUse(string root) {
            var p=new Place(root,"p"); string left=p.Left("run-20261222-101010"), other=p.Left("run-20261222-101011"), title=Path.Combine(left,"title"), via=Path.Combine(p.At,"via");
            SaveTests.Junction(via,title);
            void Stays(string what,Action choose,bool refused) {
                choose(); string said=p.Install.Check(p.Profile);
                Require(refused==(said==Install.InRuns),what+": the start is "+(said ?? "allowed")); p.Tidy(); Require(Titled(left),what+": the folder in use was cleaned away");
            }
            Stays("the data folder",()=>p.Profile.Data=title,true);
            Require(!Titled(other),"another run was not cleaned up");
            Stays("the data folder, relative",()=>p.Profile.Data=p.Install.Relative(Path.Combine(title,".")),true);
            Stays("the data folder through a link",()=>p.Profile.Data=via,false);
            Stays("the folder of before",()=>{ p.Profile.Data="data"; p.Profile.DataBeforeUse=title; },false);
            Stays("the controls file",()=>{ p.Profile.DataBeforeUse=null; p.Profile.Controls=Path.Combine(title,"controls.ini"); },false);
            p.Profile.Controls=null; p.Tidy(); Require(!Titled(left),"a folder nobody uses stayed");
            var run=p.Prepare(); try { Require(p.Install.Check(run.Changed(p.Profile))==null,"the benchmark may not use its own copy"); } finally { run.Forget(); }
        }
        /// While the copy is made, and until the run has ended, nobody else cleans it up.
        static void HeldRun(string root) {
            var p=new Place(root,"p"); int files=0; BenchmarkRun run;
            BenchmarkRun.CopyStep=_=>{ files++; p.Tidy(); };
            try { run=p.Prepare(); } finally { BenchmarkRun.CopyStep=null; }
            p.Tidy(); Require(files>9 && run.Whole(),"another launcher took files out of a run");
            run.Release(); p.Tidy(); Require(!Titled(run.Folder),"a run that nobody holds was not cleaned up");
        }
        /// A copy that is not whole does not start, whatever the reason.
        static void CutCopy(string root) {
            var p=new Place(root,"p"); int files=0, at; var before=BenchmarkRun.Listing(p.Install.Data(p.Profile));
            BenchmarkRun.CopyStep=_=>files++; try { p.Prepare().Forget(); } finally { BenchmarkRun.CopyStep=null; }
            foreach(int k in new[]{ 2, files/2, files }) {
                at=0; BenchmarkRun.CopyStep=_=>{ if(++at==k) File.Delete(Directory.GetFiles(p.Runs,"*",SearchOption.AllDirectories).First(f=>new FileInfo(f).Length>0 && !f.EndsWith(".lock"))); };
                try { Require(p.Refused("a copy that lost a file").Contains("not complete"),"a copy that lost a file"); } finally { BenchmarkRun.CopyStep=null; }
                at=0; BenchmarkRun.CopyStep=_=>{ if(++at==k) throw new IOException("There is not enough space on the disk."); };
                try { Require(p.Refused("a full disk").Contains("space"),"a full disk is not told"); } finally { BenchmarkRun.CopyStep=null; }
            }
            Require(BenchmarkRun.Listing(p.Install.Data(p.Profile)).SequenceEqual(before),"a copy that failed changed the player's files");
        }
        /// What the F10 menu keeps and the game's own graphics settings come along, and the launcher's
        /// own shaders and caches are used, wherever they are.
        static void AllSettings(string root) {
            var p=new Place(root,"p"); File.WriteAllText(Path.Combine(p.Title,"menu_style.ini"),"stream_budget = 4000\r\n");
            string far=Path.Combine(p.At,"far"); Install.Write(Path.Combine(p.Title,"storage","settings","settings.xml"),"<x/>");
            p.Profile.Cache=Path.Combine(p.At,"my cache"); p.Profile.Pipelines=Path.Combine(p.At,"my pipelines"); p.Profile.Logs=Path.Combine(p.At,"my logs"); p.Profile.Dlss=Path.Combine(p.At,"my dlls");
            foreach(bool moved in new[]{ false,true }) {
                if(moved) { Directory.Move(Path.Combine(p.Title,"storage"),far); SaveTests.Junction(Path.Combine(p.Title,"storage"),far); }
                var run=p.Prepare();
                try {
                    string to=Path.Combine(run.Title,SaveSearch.Title);
                    Require(File.ReadAllText(Path.Combine(to,"menu_style.ini"))=="stream_budget = 4000\r\n","menu_style.ini is not copied");
                    Require(File.ReadAllText(Path.Combine(to,"storage","settings","settings.xml"))=="<x/>" && File.Exists(Path.Combine(to,"storage","profile.bin")) && (File.GetAttributes(Path.Combine(to,"storage")) & FileAttributes.ReparsePoint)==0,"the storage folder is not copied");
                    var env=run.Start(p.Install,p.Profile).EnvironmentVariables;
                    Require(env["LARP_SHADER_REPLACE"]==p.Install.Shaders && env["LARP_CACHE_DIR"]==p.Profile.Cache && env["LARP_PIPELINE_CACHE_DIR"]==p.Profile.Pipelines && env["LARP_DLSS_PATH"]==p.Profile.Dlss,"the run does not use the launcher's shaders and caches");
                } finally { run.Forget(); }
            }
        }
        /// A storage folder that is a link, on a path longer than Windows takes in its plain form.
        static void FarDown(string root) {
            var p=new Place(root,String.Join("\\",Enumerable.Repeat(new string('d',60),4))); string storage=Path.Combine(p.Title,"storage"), far=Path.Combine(root,"far");
            Require(storage.Length>300,"the path is not long enough"); Directory.Move(storage,far); SaveTests.Junction(storage,far);
            var run=p.Prepare();
            try { Require(File.Exists(Path.Combine(run.Title,SaveSearch.Title,"storage","profile.bin")) && run.PlayerUnchanged(),"a storage folder behind a link far down is not copied"); }
            finally { run.Forget(); Directory.Delete(storage); }
        }
        /// The crash log and the newest dump outlive the copies, also when the next start cleans up.
        static void CrashKept(string root) {
            var p=new Place(root,"p"); string first=p.Left("run-20261222-101010"), second=p.Left("run-20261222-101011"), mine=p.Left("mine");
            void Crash(string run,string dump,int minute) { string f=Path.Combine(run,"title",SaveSearch.Title,dump); File.WriteAllText(f,dump); File.SetLastWriteTimeUtc(f,Place.Day.AddMinutes(minute)); }
            string Results(string run) { return String.Join("|",Directory.GetFiles(Path.Combine(run,"results")).Select(Path.GetFileName).OrderBy(x=>x,StringComparer.Ordinal)); }
            File.WriteAllText(Path.Combine(first,"title",SaveSearch.Title,"crashes.log"),"where it crashed"); Crash(first,"crash-1-7.dmp",1); Crash(first,"crash-2-7.dmp",2); File.WriteAllText(Path.Combine(mine,"results","crash-0-1.dmp"),"mine");
            Require(new BenchmarkRun { Folder=first }.KeepCrash() && Results(first)=="crash-2-7.dmp|crashes.log|result.json" && File.ReadAllText(Path.Combine(first,"results","crashes.log"))=="where it crashed","kept of a crash: "+Results(first));
            // What is written of a stall, or was asked for, is kept too, but is not told as a crash.
            string third=p.Left("run-20261222-101012"), title=Path.Combine(third,"title"); foreach(string file in new[]{ "stalls.log",Path.Combine(SaveSearch.Title,"samples-1-2.lsmp"),Path.Combine("rr-raw","frame-5","a.bin") }) Install.Write(Path.Combine(title,file),"kept");
            Require(!new BenchmarkRun { Folder=third }.KeepCrash() && Results(third)=="result.json|samples-1-2.lsmp|stalls.log" && File.Exists(Path.Combine(third,"results","rr-raw","frame-5","a.bin")) && !Directory.Exists(Path.Combine(title,"rr-raw")),"kept beside a crash: "+Results(third));
            Crash(second,"crash-3-8.dmp",3); p.Tidy();
            Require(!Titled(first) && !Titled(second) && Results(second)=="crash-3-8.dmp|result.json" && Results(first)=="crashes.log|result.json" && Results(mine)=="crash-0-1.dmp|result.json","dumps after the next one: "+Results(first)+" and "+Results(second)+" and "+Results(mine));
        }
        /// Saves that were moved to another drive are compared like any others.
        static void MovedSaves(string root) {
            foreach(string which in new[]{ "title","saves" }) {
                var p=new Place(root,which); string from=which=="saves" ? Path.Combine(p.Title,"saves") : p.Title, away=Path.Combine(p.At,"away");
                Directory.Move(from,away); SaveTests.Junction(from,away);
                // One that leads back up ends all the same; one that leads nowhere is told.
                SaveTests.Junction(Path.Combine(away,"round"),p.Install.Data(p.Profile));
                Require(BenchmarkRun.Listing(p.Install.Data(p.Profile)).Keys.Any(k=>k.Contains("SARC0000")),which+" behind a link is not looked at");
                var run=p.Prepare();
                try {
                    Require(run.PlayerUnchanged() && run.PlayerChange()=="",which+" behind a link counts as changed at once");
                    File.AppendAllText(p.Blob("SARC0000"),"changed"); Require(run.PlayerChange().Contains("changed during the run"),"a change behind a link is not noticed: "+run.PlayerChange());
                } finally { run.Forget(); }
                Directory.Delete(Path.Combine(away,"round"));
            }
        }
        /// Never an older save in place of one that cannot be read just now, and never "save once first".
        static void HeldSave(string root) {
            var p=new Place(root,"p"); Func<DateTime,string> at=day=>day.ToLocalTime().ToString("d MMMM yyyy, HH:mm",System.Globalization.CultureInfo.InvariantCulture);
            string Held(string name) { using(new FileStream(p.Blob(name),FileMode.Open,FileAccess.Read,FileShare.None)) return p.Refused(name+" held by another program"); }
            foreach(string name in new[]{ "SARC0000","SARC0001","SettingsProfileSettings","Player" }) { string said=Held(name); Require(said.Contains("could not be read") && !said.Contains(p.At),name+" held by another program: "+said); }
            using(new FileStream(p.Blob("SARC0000"),FileMode.Open,FileAccess.ReadWrite,FileShare.ReadWrite)) Require(p.Refused("a save open for writing").Contains("could not be read"),"a save open for writing");
            foreach(string name in new[]{ "SARC0000","SettingsProfileSettings" }) foreach(string folder in new[]{ p.Container(name), Path.GetDirectoryName(p.Blob(name)) }) using(new SaveTests.Closed(folder,p.Service)) {
                string said=p.Refused(name+" that may not be opened"); Require(said.Contains("could not be read") && !said.Contains(p.At),name+" that may not be opened: "+said);
            }
            // The autosave is not used here, so it may be held; the save that is used has a name.
            using(new FileStream(p.Blob("SARC0015"),FileMode.Open,FileAccess.Read,FileShare.None)) { var run=p.Prepare(); try { Require(run.Save=="Night Shift, "+at(Place.Day.AddDays(-3).AddMinutes(-7)),"the save is named "+run.Save); } finally { run.Forget(); } }
            foreach(string name in new[]{ "SARC0000","SARC0001" }) Directory.Delete(p.Container(name),true);
            Require(Held("SARC0015").Contains("could not be read"),"an autosave held by another program");
            var auto=p.Prepare(); try { Require(auto.Save=="Harbour Run, "+at(Place.Day)+" (autosave)","the autosave is named "+auto.Save); } finally { auto.Forget(); }
        }
        /// A folder the benchmark has no use for does not stop it, and it is said that it was not compared.
        static void ShutFolder(string root) {
            var p=new Place(root,"p"); BenchmarkRun run=null; string held=Path.Combine(p.Title,"settings.ini");
            using(new FileStream(held,FileMode.Open,FileAccess.Read,FileShare.None)) { string said=p.Refused("settings.ini held by another program"); Require(said.StartsWith("Your settings.ini could not be read") && !said.Contains(p.At),"settings.ini held by another program: "+said); }
            using(new SaveTests.Closed(p.Container("Gallery"),p.Service))
                try {
                    run=p.Prepare(); string said=run.PlayerChange(); Require(said.StartsWith("Not all of") && said.Contains("Gallery"),"a folder that cannot be read: "+said);
                    File.AppendAllText(held,"x"); Require(run.PlayerChange().Contains("changed during the run"),"a change beside a folder that cannot be read is not told");
                } finally { run?.Forget(); }
            // It could be read before the run and cannot be read after it: not "changed".
            run=p.Prepare(); try { using(new SaveTests.Closed(p.Container("Gallery"),p.Service)) Require(run.PlayerChange().StartsWith("Not all of") && !run.PlayerUnchanged(),"a folder that can no longer be read: "+run.PlayerChange()); } finally { run.Forget(); }
        }
        static void NoRecord(string root) {
            var p=new Place(root,"p"); var run=p.Prepare(); Require(run.Notes.Count==0,"a note without a reason"); run.Forget();
            Directory.Delete(p.Container("Player"),true); run=p.Prepare(); run.Forget(); Require(run.Notes.Single().Contains("no player record"),"a missing player record is not told");
        }
        static void ReadOnlyLeft(string root) {
            var p=new Place(root,"p"); string left=p.Left("run-20261222-101010"), outside=Path.Combine(p.At,"outside"), kept=Path.Combine(outside,"kept"); Install.Write(kept,"k");
            foreach(string file in new[]{ kept, Path.Combine(left,"title",SaveSearch.Title,"save") }) File.SetAttributes(file,FileAttributes.ReadOnly);
            File.SetAttributes(Path.Combine(left,"title",SaveSearch.Title),FileAttributes.ReadOnly); SaveTests.Junction(Path.Combine(left,"title","link"),outside);
            p.Tidy(); bool whole=File.Exists(kept) && (File.GetAttributes(kept) & FileAttributes.ReadOnly)!=0; File.SetAttributes(kept,FileAttributes.Normal);
            Require(!Titled(left),"a read-only file keeps the copies"); Require(whole,"cleaning up reached through a link");
        }
        static void FolderGone(string root) {
            var p=new Place(root,"p"); var run=p.Prepare(); string data=p.Install.Data(p.Profile), away=Path.Combine(p.At,"away");
            Directory.Move(data,away); try { Require(run.PlayerChange().StartsWith("Your own data folder could not be compared"),"a data folder that is gone: "+run.PlayerChange()); } finally { Directory.Move(away,data); run.Forget(); }
        }
        static void OddResults(string root) {
            var run=new BenchmarkRun { Folder=Path.Combine(root,"run-20261222-101010") }; string file=Path.Combine(run.Results,"result.json"); const string head="{\"format\":\"liveleek-benchmark-1\",";
            void Says(string text,int exit,bool stopped,string words) { if(text==null) File.Delete(file); else Install.Write(file,text); var r=run.ReadResult(exit,stopped); Require(!r.finished && r.reason==words,"a result: "+r.reason); }
            Directory.CreateDirectory(run.Results); int fault=unchecked((int)0xC0000005);
            Says(null,fault,false,"The game crashed with code 0xC0000005 and left no result."); Says(null,-1,false,"The game was ended and left no result."); Says(null,78,false,"The game cannot use this graphics card or its driver: it closed with code 78 and left no result.");
            Says(head+"\"finished\":true}",0,false,"It says that it finished, but it has no figures."); Says(head+"\"finished\":true,\"pad\":\""+new string('x',5<<20)+"\"}",0,false,"Its result file is far too large to be one, so it was not read.");
            // What stands there while the run goes on, for a run that says nothing more.
            string going=head+"\"provisional\":true,\"finished\":false,\"reason\":\"The game ended in Swamp, before the benchmark was finished.\",\"zones\":[{\"name\":\"Ocean Beach\",\"fps\":26.1,\"low1\":19},{\"name\":\"Swamp\"}]}";
            Says(going,0,false,"The game ended in Swamp, before the benchmark was finished."); Says(going,fault,false,"The game ended in Swamp, before the benchmark was finished. The game crashed with code 0xC0000005.");
            Says(going,-1,true,"It was stopped."); Require(run.ReadResult(0,false).zones.Count(z=>z.fps!=null)==1,"the parts measured before the end are lost");
            Says(going.Replace("\"provisional\":true,",""),5,true,"The game ended in Swamp, before the benchmark was finished.");
            // 0 is a figure here.
            Install.Write(file,head+"\"finished\":true,\"game\":{\"fps\":30,\"within_33ms_percent\":0,\"frames_over_50ms\":0,\"frames_over_100ms\":-1}}"); var steady=run.ReadResult(0,false);
            Require(steady.finished && steady.within33==0 && steady.over50==0 && steady.over100==null,"the figures of steadiness");
            Install.Write(Path.Combine(run.Results,"status.json"),new string('x',5<<20)); Require(run.ReadStage()==null,"a status file that is far too large");
        }

        internal static void Run(string scratch) {
            string root=Path.Combine(scratch,"benchmark-"+Guid.NewGuid().ToString("N"));
            var program=Launcher.BenchmarkProgram; var patience=Launcher.BenchmarkPatience; var young=BenchmarkRun.Young; var names=SaveSearch.ProcessNames;
            var idle=new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "explorer" };
            string wasName=Environment.GetEnvironmentVariable(Launcher.NameKey);
            var closing=Launcher.BenchmarkClosing; var output=Launcher.OutputPatience;
            Process standing=null;
            try {
                SaveSearch.ProcessNames=()=>idle; BenchmarkRun.Young=TimeSpan.Zero;
                foreach(var fault in Faults) fault.Run(Path.Combine(root,fault.Name));
                var install=new Install(Path.Combine(root,"Liveleek"));
                Directory.CreateDirectory(install.Shaders); File.WriteAllText(install.Runtime,"inert"); File.WriteAllText(Path.Combine(install.Shaders,"t.dxil"),"inert");
                var profile=new Profile { Game=Path.Combine(root,"game") };
                Directory.CreateDirectory(profile.Game); File.WriteAllText(install.GameExe(profile),"inert");
                File.WriteAllText(Path.Combine(profile.Game,"MicrosoftGame.config"),"<Game><TitleId>"+SaveSearch.Title+"</TitleId></Game>");
                profile.Advanced[Launcher.NameKey]="Lucia"; profile.Advanced["LARP_ANISO"]="8"; profile.Upscaler="fsr"; profile.Console="series-s";
                install.Save(profile);
                string saved=File.ReadAllText(install.Saved), title=Path.Combine(install.Data(profile),SaveSearch.Title), runs=BenchmarkRun.Root(install);
                Func<string[]> made=()=>Directory.Exists(runs) ? Directory.GetDirectories(runs) : new string[0];

                ProcessStartInfo asked=null; int started=0; string result=null; bool lasting=false; int code=0; Action<string> meanwhile=null;
                Launcher.BenchmarkProgram=start=> {
                    asked=start; started++;
                    string folder=start.EnvironmentVariables["LARP_BENCHMARK"];
                    if(result!=null) File.WriteAllText(Path.Combine(folder,"results","result.json"),result);
                    meanwhile?.Invoke(folder);
                    string system=Environment.GetFolderPath(Environment.SpecialFolder.System);
                    return new ProcessStartInfo(Path.Combine(system,lasting ? "ping.exe" : "cmd.exe"),lasting ? "-n 120 127.0.0.1" : "/c exit "+code) { UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true, RedirectStandardError=true };
                };
                var pushed=new List<string>();
                var host=new Launcher(install,profile,null,true); host.StartWeb(new UiState { Tour=UiState.TourNow },false,pushed.Add);
                try {
                    JsonElement Dispatch(object request)=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                    JsonElement Poll()=>Dispatch(new { kind="poll" });
                    JsonElement Start()=>Dispatch(new { kind="benchmark", action="start-own" });
                    JsonElement Until(Func<JsonElement,bool> seen,string what) {
                        for(long end=Environment.TickCount64+30000;Environment.TickCount64<end;Thread.Sleep(15)) { Application.DoEvents(); var now=Poll(); if(seen(now)) return now; }
                        throw new Exception("Benchmark: "+what+" did not come.");
                    }
                    bool Active(JsonElement s)=>s.GetProperty("benchmark").GetProperty("active").GetBoolean();
                    JsonElement Ended() { var now=Until(s=>!Active(s),"the end"); return now.GetProperty("benchmark").GetProperty("result"); }

                    // Without its files the button cannot be pressed, and a request all the same starts nothing.
                    Require(!Poll().GetProperty("benchmark").GetProperty("available").GetBoolean() && Start().GetProperty("failed").GetBoolean() && started==0,"it is offered without its files");
                    Files(install); Require(Poll().GetProperty("benchmark").GetProperty("available").GetBoolean(),"its files bring no button");
                    // Nothing to copy: said, nothing started, nothing left.
                    void Refused(string why,string words) {
                        var now=Start(); Require(now.GetProperty("failed").GetBoolean() && now.GetProperty("message").GetString().Contains(words) && started==0 && made().Length==0 && !now.GetProperty("running").GetBoolean(),why+": "+now.GetProperty("message").GetString());
                    }
                    Refused("without any save",BenchmarkRun.SaveFirst);
                    var day=new DateTime(2026,12,20,18,30,0,DateTimeKind.Utc);
                    Player(install,profile,day);
                    string service=Path.Combine(title,"saves",SaveSearch.User,SaveSamples.Service), kept=Path.Combine(service,SaveSearch.ContainerFolder("SettingsProfileSettings")), aside=Path.Combine(root,"aside");
                    Directory.Move(kept,aside); Refused("without the game's settings",BenchmarkRun.SaveFirst); Directory.Move(aside,kept);
                    var saves=Directory.GetDirectories(service,"SARC*"); Directory.CreateDirectory(aside);
                    foreach(string folder in saves) Directory.Move(folder,Path.Combine(aside,Path.GetFileName(folder)));
                    Refused("with settings and no save",BenchmarkRun.SaveFirst);
                    foreach(string folder in saves) Directory.Move(Path.Combine(aside,Path.GetFileName(folder)),folder);
                    Directory.Delete(aside);
                    // A game runs, whoever started it.
                    foreach(string busy in new[]{ "larp","larp-compat" }) { SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { busy }; Refused("while "+busy+" runs","Close the game first"); }
                    SaveSearch.ProcessNames=()=>idle;
                    // A link among the files is never followed.
                    string chosen=Path.Combine(service,SaveSearch.ContainerFolder("SARC0000"));
                    Directory.Move(chosen,aside);
                    SaveTests.Junction(chosen,aside);
                    Require(Directory.Exists(chosen),"the test could not make its link");
                    Refused("with a link for a save","is a link"); Directory.Delete(chosen); Directory.Move(aside,chosen);

                    var before=BenchmarkRun.Listing(install.Data(profile)); string controls=File.ReadAllText(install.ControlFile(profile));
                    void Untouched(string when) {
                        Require(BenchmarkRun.Listing(install.Data(profile)).SequenceEqual(before) && File.ReadAllText(install.ControlFile(profile))==controls,when+": the player's files changed");
                        Require(File.ReadAllText(install.Saved)==saved && profile.Data=="data" && profile.Advanced[Launcher.NameKey]=="Lucia" && !profile.Advanced.ContainsKey("LARP_BENCHMARK"),when+": the profile changed");
                    }

                    // A whole run. While it is made: only copies, and only what is needed.
                    Environment.SetEnvironmentVariable(Launcher.NameKey,"Inherited");
                    result=Whole; lasting=true; string given=null;
                    meanwhile=folder=> {
                        given=folder; string to=Path.Combine(folder,"title",SaveSearch.Title), there=Path.Combine(to,"saves",SaveSearch.User,SaveSamples.Service);
                        Require(String.Join("|",Directory.GetDirectories(there).Select(d=>Path.GetFileName(d).Split('~')[0]).OrderBy(x=>x,StringComparer.Ordinal))=="Player|SARC0000|SettingsProfileSettings" && File.Exists(Path.Combine(to,"storage","profile.bin")),"copied: "+String.Join("|",Directory.GetDirectories(there).Select(Path.GetFileName)));
                        Require(File.ReadAllText(Path.Combine(to,"settings.ini"))==File.ReadAllText(Path.Combine(title,"settings.ini")) && File.ReadAllText(Path.Combine(folder,"title","controls.ini"))==controls,"the player's settings.ini or controls.ini was not copied");
                        foreach(string entry in Directory.EnumerateFileSystemEntries(folder,"*",SearchOption.AllDirectories)) Require((File.GetAttributes(entry) & FileAttributes.ReparsePoint)==0 && Path.GetFileName(entry)!="data","a link, or a folder called data: "+entry);
                        // Not hard links either: what the game writes there stays there.
                        foreach(string file in Directory.GetFiles(Path.Combine(folder,"title"),"*",SearchOption.AllDirectories)) File.AppendAllText(file,"written by the game");
                    };
                    var now=Start(); standing=host.BenchmarkProcess;
                    Require(!now.GetProperty("failed").GetBoolean() && started==1 && Active(now) && now.GetProperty("running").GetBoolean() && !now.GetProperty("ready").GetBoolean() && now.GetProperty("status").GetString()=="Benchmark running","it did not start: "+now.GetProperty("message").GetString());
                    Require(host.TakeMinimizeRequest() && made().Length==1 && given==made()[0] && System.Text.RegularExpressions.Regex.IsMatch(Path.GetFileName(given),@"^run-\d{8}-\d{6}$"),"the run's folder: "+given);
                    // The start is Play's own, but for what the benchmark needs.
                    var usual=install.StartInfo(profile); var differs=new List<string>();
                    foreach(string key in usual.EnvironmentVariables.Keys.Cast<string>().Concat(asked.EnvironmentVariables.Keys.Cast<string>()).Distinct(StringComparer.OrdinalIgnoreCase))
                        if((usual.EnvironmentVariables.ContainsKey(key) ? usual.EnvironmentVariables[key] : null)!=(asked.EnvironmentVariables.ContainsKey(key) ? asked.EnvironmentVariables[key] : null)) differs.Add(key.ToUpperInvariant());
                    Require(String.Join("|",differs.OrderBy(x=>x,StringComparer.Ordinal))=="LARP_BENCHMARK|LARP_CONTROLS_INI|LARP_DATA_DIR|LARP_GAMERTAG|LARP_NO_MODS|LARP_SKIP_INTRO" && asked.Arguments==usual.Arguments && asked.FileName==usual.FileName,"the start differs in "+String.Join("|",differs));
                    Require(asked.EnvironmentVariables["LARP_DATA_DIR"]==Path.Combine(given,"title") && asked.EnvironmentVariables["LARP_CONTROLS_INI"]==Path.Combine(given,"title","controls.ini") &&
                        asked.EnvironmentVariables["LARP_NO_MODS"]=="1" && asked.EnvironmentVariables["LARP_SKIP_INTRO"]=="1" && !asked.EnvironmentVariables.ContainsKey(Launcher.NameKey),"the benchmark's own variables");
                    Environment.SetEnvironmentVariable(Launcher.NameKey,wasName);
                    Untouched("while it runs");
                    // One at a time, by either button.
                    Require(Start().GetProperty("failed").GetBoolean() && started==1,"a second benchmark started"); Dispatch(new { kind="launch" }); Require(started==1 && made().Length==1 && Active(Poll()),"Play started beside the benchmark");
                    // The stage: none yet, whole, cut off (the last one stays), out of range.
                    string status=Path.Combine(given,"results","status.json"); Func<JsonElement> stage=()=>Poll().GetProperty("benchmark");
                    Require(stage().GetProperty("stage").ValueKind==JsonValueKind.Null,"a stage without a file");
                    File.WriteAllText(status,"{\"stage\":\"flying\",\"text\":\"Zone 3 of 6\",\"done\":0.4}"); Require(stage().GetProperty("text").GetString()=="Zone 3 of 6" && stage().GetProperty("done").GetDouble()==0.4,"the stage is not shown");
                    foreach(string bad in new[]{ "{\"stage\":\"fly","","[1]","{\"stage\":\"\\ud800\"}" }) { File.WriteAllText(status,bad); Require(stage().GetProperty("text").GetString()=="Zone 3 of 6","a status file that cannot be read took the stage away: "+bad); }
                    File.WriteAllText(status,"{\"stage\":\"later\",\"done\":7}"); Require(stage().GetProperty("done").GetDouble()==1 && stage().GetProperty("text").GetString()=="","a stage this launcher does not know");
                    using(new FileStream(status,FileMode.Open,FileAccess.ReadWrite,FileShare.None)) Require(stage().GetProperty("stage").GetString()=="later","a status file being written broke the page");
                    pushed.Clear(); standing.Kill(); var end=Ended();
                    Require(end.GetProperty("finished").GetBoolean() && end.GetProperty("fps").GetDouble()==24.61 && end.GetProperty("shown").GetDouble()==96.4 && end.GetProperty("generator").GetString()=="dlss" && end.GetProperty("frames").GetDouble()==4210 &&
                        end.GetProperty("zones").GetArrayLength()==2 && end.GetProperty("zones")[1].GetProperty("fps").ValueKind==JsonValueKind.Null && end.GetProperty("output").GetString()=="3440x1440" && end.GetProperty("warnings")[0].GetString()=="On battery" && end.GetProperty("saves").GetString()=="" && end.GetProperty("save").GetString().StartsWith("Night Shift, "),"the result: "+end);
                    Require(pushed.Any(p=>p.Contains("Ocean Beach")) && Poll().GetProperty("message").GetString()=="Benchmark finished: 24.6 frames per second." && Poll().GetProperty("ready").GetBoolean(),"the end is not told: "+Poll().GetProperty("message").GetString());
                    Require(!Directory.Exists(Path.Combine(given,"title")) && File.Exists(Path.Combine(given,"results","result.json")),"the copies stayed, or the result went");
                    Untouched("after success");

                    // Every kind of ending. Exit code 0 is not success, and another code is not failure.
                    lasting=false; meanwhile=null;
                    JsonElement Case(string file,int exit) { result=file; code=exit; var s=Start(); Require(!s.GetProperty("failed").GetBoolean(),"it did not start again: "+s.GetProperty("message").GetString()); var r=Ended(); Untouched("after "+(file ?? "no file")); return r; }
                    void Fails(string file,int exit,string words) { var r=Case(file,exit); Require(!r.GetProperty("finished").GetBoolean() && r.GetProperty("reason").GetString().Contains(words) && r.GetProperty("fps").ValueKind==JsonValueKind.Null,"for "+(file ?? "no file")+": "+r); }
                    Fails(null,0,"left no result"); Fails(null,3,"with code 3"); Fails("",0,"cut off"); Fails(Whole.Substring(0,Whole.Length/2),0,"cut off"); Fails("[]",0,"does not know"); Fails("null",0,"does not know");
                    Fails(Whole.Replace("benchmark-1","benchmark-2"),0,"does not know"); Fails("{\"format\":\"\\ud800\"}",0,"cut off");
                    Fails("{\"format\":\"liveleek-benchmark-1\",\"finished\":false,\"reason\":\"No way into the menus.\"}",0,"No way into the menus."); Fails("{\"format\":\"liveleek-benchmark-1\"}",0,"No reason"); Fails("{\"format\":\"liveleek-benchmark-1\",\"finished\":\"true\"}",0,"No reason");
                    var odd=Case("{\"format\":\"liveleek-benchmark-1\",\"finished\":true,\"game\":{\"fps\":0,\"low1\":-3,\"median_ms\":\"40\",\"p99_ms\":50,\"frames\":1e999},\"zones\":[3,{\"name\":5}],\"shown\":[],\"warnings\":[1,\"\"]}",5);
                    Require(odd.GetProperty("finished").GetBoolean() && new[]{ "fps","low1","median","frames","shown" }.All(k=>odd.GetProperty(k).ValueKind==JsonValueKind.Null) && !odd.GetProperty("generated").GetBoolean() && odd.GetProperty("zones").GetArrayLength()==1 && odd.GetProperty("warnings").GetArrayLength()==0,"figures that are none: "+odd);
                    Require(made().All(r=>!Directory.Exists(Path.Combine(r,"title")) && Directory.Exists(Path.Combine(r,"results"))),"a run left its copies");

                    // Stop: a program without a window cannot be asked, so it is ended after the wait.
                    lasting=true; result=null; Launcher.BenchmarkPatience=TimeSpan.FromMilliseconds(700);
                    Start(); standing=host.BenchmarkProcess; now=Dispatch(new { kind="benchmark", action="stop" });
                    Require(Active(now) && now.GetProperty("benchmark").GetProperty("stopping").GetBoolean() && !standing.HasExited,"Stop ended the game without waiting");
                    end=Ended(); Require(end.GetProperty("reason").GetString()=="It was stopped.","a run that was stopped: "+end); Untouched("after Stop"); Launcher.BenchmarkPatience=patience;
                    // It has written its last word and stays all the same: ended, and its result is shown.
                    result=Whole; Launcher.BenchmarkClosing=TimeSpan.FromMilliseconds(700); meanwhile=folder=>File.WriteAllText(Path.Combine(folder,"results","status.json"),"{\"stage\":\"flying\",\"done\":0.9}");
                    Start(); standing=host.BenchmarkProcess; string going=Path.Combine(asked.EnvironmentVariables["LARP_BENCHMARK"],"results","status.json");
                    for(long until=Environment.TickCount64+1500;Environment.TickCount64<until;Thread.Sleep(15)) { Application.DoEvents(); Require(Active(Poll()) && !standing.HasExited,"a run that flies was ended"); }
                    File.WriteAllText(going,"{\"stage\":\"finished\",\"done\":1}"); end=Ended(); Require(end.GetProperty("finished").GetBoolean() && end.GetProperty("fps").GetDouble()==24.61,"a game that stays open after the benchmark: "+end);
                    Untouched("after a game that stayed open"); Launcher.BenchmarkClosing=closing;
                    // The game has gone, and a program it started still holds its output (for 12 seconds).
                    Launcher.OutputPatience=TimeSpan.FromMilliseconds(300); meanwhile=null; var plain=Launcher.BenchmarkProgram;
                    Launcher.BenchmarkProgram=start=>{ var game=plain(start); game.FileName=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System),"cmd.exe"); game.Arguments="/c start /b ping -n 13 127.0.0.1"; return game; };
                    var watch=Stopwatch.StartNew(); Start(); end=Ended(); Require(end.GetProperty("finished").GetBoolean() && watch.Elapsed<TimeSpan.FromSeconds(8),"the end came only after "+watch.Elapsed); Launcher.BenchmarkProgram=plain; Launcher.OutputPatience=output;
                    // A crash: what the game wrote about it stays, and it is said where. The result comes up on
                    // whatever page is open then, and its folder can be asked for there.
                    lasting=false; code=5; result=null; string crashed=null; meanwhile=folder=>{ crashed=folder; File.WriteAllText(Path.Combine(folder,"title",SaveSearch.Title,"crashes.log"),"where it crashed"); };
                    Start(); Require(Dispatch(new { kind="navigate", page="Settings" }).GetProperty("benchmark").ValueKind==JsonValueKind.Null || !Running(),"a run shows on another page"); bool Running()=>host.BenchmarkProcess!=null;
                    now=Until(s=>s.GetProperty("benchmark").ValueKind==JsonValueKind.Object,"the result on another page"); end=now.GetProperty("benchmark").GetProperty("result");
                    Require(now.GetProperty("page").GetString()=="Settings" && end.GetProperty("reason").GetString().Contains("with code 5") && end.GetProperty("warnings").EnumerateArray().Any(w=>w.GetString().Contains("results folder")) && File.ReadAllText(Path.Combine(crashed,"results","crashes.log"))=="where it crashed","a crash: "+end);
                    bool open=true; try { Start(); } catch(InvalidOperationException) { open=false; } Require(!open,"a benchmark starts from another page");
                    Dispatch(new { kind="navigate", page="Play" }); code=0; meanwhile=null;
                    // The credit under the button, and where it leads.
                    string html=WebHost.Markup(); Require(Launcher.BenchmarkSource=="https://github.com/PoolBoyVI/rbench" && html.Contains("Benchmark by <button class=\"linkbutton\" id=\"bench-source\" data-bench=\"source\"") && html.Contains(">rbench</button>"),"the credit is not linked");
                    // The player's folder written to meanwhile: reported, never hidden.
                    lasting=false; result=Whole; string extra=Path.Combine(title,"extra.txt"); meanwhile=_=>File.WriteAllText(extra,"x");
                    Start(); Require(Ended().GetProperty("saves").GetString().Contains("changed during the run"),"a change in the player's folder is not reported"); File.Delete(extra); meanwhile=null;
                    // A start that fails leaves nothing and says so.
                    int had=made().Length; var stand=Launcher.BenchmarkProgram; Launcher.BenchmarkProgram=_=>new ProcessStartInfo(Path.Combine(root,"nothing.exe")) { UseShellExecute=false, RedirectStandardOutput=true, RedirectStandardError=true };
                    now=Start(); Require(now.GetProperty("failed").GetBoolean() && made().Length==had && !Active(now) && now.GetProperty("ready").GetBoolean(),"a start that failed left something"); Launcher.BenchmarkProgram=stand; Untouched("after a failed start");
                    // The newest autosave where nothing was saved by hand.
                    foreach(string hand in new[]{ "SARC0000","SARC0001" }) Directory.Move(Path.Combine(service,SaveSearch.ContainerFolder(hand)),Path.Combine(root,hand));
                    string took=null; meanwhile=folder=>took=Directory.GetDirectories(folder,"SARC*",SearchOption.AllDirectories).Select(Path.GetFileName).Single(); Start(); Ended(); meanwhile=null;
                    Require(took==SaveSearch.ContainerFolder("SARC0015"),"without a save by hand it took "+took);
                    foreach(string hand in new[]{ "SARC0000","SARC0001" }) Directory.Move(Path.Combine(root,hand),Path.Combine(service,SaveSearch.ContainerFolder(hand)));
                    // The window goes while the game runs: the copies still go when it ends.
                    lasting=true; Start(); standing=host.BenchmarkProcess; string last=asked.EnvironmentVariables["LARP_BENCHMARK"];
                    host.Dispose(); standing.Kill();
                    for(int i=0;i<400 && Directory.Exists(Path.Combine(last,"title"));i++) Thread.Sleep(25);
                    Require(!Directory.Exists(Path.Combine(last,"title")),"copies stayed after the window was closed"); Untouched("after a closed window");
                } finally { host.Dispose(); }

                // The launcher was ended: the next start cleans up, but not under a running game, and
                // never anything it did not make.
                string left=Path.Combine(runs,"run-20261222-101010"), foreign=Path.Combine(runs,"mine");
                foreach(string folder in new[]{ left,foreign }) { Install.Write(Path.Combine(folder,"title","x","save"),"x"); Install.Write(Path.Combine(folder,"results","result.json"),"{}"); }
                File.SetAttributes(Path.Combine(left,"title","x","save"),FileAttributes.Normal);
                SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "larp" }; BenchmarkRun.Tidy(install,profile); Require(Directory.Exists(Path.Combine(left,"title")),"the folder of a game that runs was cleaned away");
                SaveSearch.ProcessNames=()=>idle; BenchmarkRun.Young=TimeSpan.FromMinutes(1); BenchmarkRun.Tidy(install,profile); Require(Directory.Exists(Path.Combine(left,"title")),"a run being made was cleaned away");
                BenchmarkRun.Young=TimeSpan.Zero;
                using(var again=new Launcher(install,profile,null,true)) {
                    again.StartWeb(new UiState { Tour=UiState.TourNow },false,_=>{ });
                    for(int i=0;i<400 && Directory.Exists(Path.Combine(left,"title"));i++) Thread.Sleep(25);
                }
                Require(!Directory.Exists(Path.Combine(left,"title")) && File.Exists(Path.Combine(left,"results","result.json")) && Directory.Exists(Path.Combine(foreign,"title")),"cleaning up at a start");
            } finally {
                Launcher.BenchmarkProgram=program; Launcher.BenchmarkPatience=patience; BenchmarkRun.Young=young; SaveSearch.ProcessNames=names; Launcher.BenchmarkClosing=closing; Launcher.OutputPatience=output; BenchmarkRun.CopyStep=null;
                Environment.SetEnvironmentVariable(Launcher.NameKey,wasName);
                try { if(standing!=null && !standing.HasExited) standing.Kill(); } catch(InvalidOperationException) { }
                for(int again=20;Directory.Exists(root);again--) try { Directory.Delete(root,true); } catch(IOException) when(again>0) { Thread.Sleep(50); } catch(UnauthorizedAccessException) when(again>0) { Thread.Sleep(50); }
            }
        }
    }
}
