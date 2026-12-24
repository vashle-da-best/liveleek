using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Diagnostics.Eventing.Reader;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;
using System.Windows.Forms;
using LiveleekHardware;
using Microsoft.Win32;

namespace Liveleek {
    /// The run of the game that is not judged yet (1.3.58), kept beside liveleek-ui.json, so that a
    /// crash is still offered when the launcher was gone by then. Removed once the run was judged a
    /// good one or its report is shown: a report is offered once.
    internal sealed class CrashSession {
        public string Version { get; set; }
        public int Process { get; set; }
        /// When the game's process and the launcher that waits for it were started, in UTC ticks:
        /// Windows gives a process number to another program later.
        public long Started { get; set; }
        public int Owner { get; set; }
        public long OwnerStarted { get; set; }
        public string Log { get; set; }
        /// The folder crashes.log is written to.
        public string Data { get; set; }
        /// The benchmark's folder; null for Play.
        public string Benchmark { get; set; }
        public bool ModsOn { get; set; }
        public bool Diagnostic { get; set; }
        /// LARP_LOG was set to something that leaves ordinary lines out.
        public bool Quiet { get; set; }
        public List<string> Settings { get; set; }=new List<string>();
        public List<string> Mods { get; set; }=new List<string>();
        public int? Code { get; set; }
        public long Ended { get; set; }
        /// Ended by the launcher's own Stop button.
        public bool Stopped { get; set; }
        /// The launcher that read the game's output had gone before the end.
        public bool Cut { get; set; }

        internal static string FileFor(Install install) { return Path.Combine(install.Root,"liveleek-session.json"); }
        internal static CrashSession Load(Install install) {
            try {
                string file=FileFor(install); if(!File.Exists(file) || new FileInfo(file).Length>1<<20) return null;
                var s=JsonSerializer.Deserialize<CrashSession>(File.ReadAllText(file));
                if(s==null || s.Process<=0 || s.Started<=0 || s.Started>DateTime.MaxValue.Ticks || String.IsNullOrEmpty(s.Log)) return null;
                s.Settings??=new List<string>(); s.Mods??=new List<string>(); return s;
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(JsonException) { }
            return null;
        }
        /// Never fatal: in a folder that cannot be written, only a report after a restart is lost.
        internal void Save(Install install) {
            try { Install.Write(FileFor(install),JsonSerializer.Serialize(this)); } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }
        internal static void Forget(Install install) { try { File.Delete(FileFor(install)); } catch(IOException) { } catch(UnauthorizedAccessException) { } }
        /// The process if it still runs and is the same one.
        internal static Process Alive(int id,long started) {
            Process p=null;
            try { p=System.Diagnostics.Process.GetProcessById(id); if(!p.HasExited && Math.Abs(p.StartTime.ToUniversalTime().Ticks-started)<TimeSpan.TicksPerSecond) return p; }
            catch(ArgumentException) { } catch(InvalidOperationException) { } catch(System.ComponentModel.Win32Exception) { }
            p?.Dispose(); return null;
        }
    }

    /// What is shown.
    internal sealed class CrashShown {
        internal string Id, What, Reason, Full, Short, File, Folder, Note="";
        internal string[] Advice;
        internal bool Known, NoteBad, Benchmark;
        /// The benchmark's run it is about, by the name of its folder; null for Play.
        internal string Run;
    }

    /// Facts of this PC for the report. Nothing here is sent anywhere.
    internal static class CrashPc {
        [DllImport("secur32.dll",CharSet=CharSet.Unicode,EntryPoint="GetUserNameExW")] static extern bool GetUserNameEx(int format,StringBuilder name,ref uint size);
        static readonly Regex Number=new Regex(@"^\d{1,5}(\.\d{1,5}){1,3}\z",RegexOptions.CultureInvariant);

        /// Names that must not be in a report: of the account, the PC, the player and the saves.
        internal static List<string> Names(Profile profile,string saves) {
            var names=new List<string> { Environment.UserName, Environment.UserDomainName, Environment.MachineName, Environment.GetEnvironmentVariable(Launcher.NameKey), Environment.GetEnvironmentVariable("COMPUTERNAME") };
            string home=Environment.GetFolderPath(Environment.SpecialFolder.UserProfile); if(home.Length>3) names.Add(Path.GetFileName(home.TrimEnd('\\','/')));
            if(profile.Advanced.TryGetValue(Launcher.NameKey,out string player)) names.Add(player);
            try { var full=new StringBuilder(256); uint size=256; if(GetUserNameEx(3,full,ref size)) { names.Add(full.ToString()); names.AddRange(full.ToString().Split(' ',',').Where(p=>p.Trim('.').Length>2)); } }
            catch(DllNotFoundException) { } catch(EntryPointNotFoundException) { }
            try {
                if(Directory.Exists(saves)) foreach(string folder in Directory.EnumerateDirectories(saves,"SARC*",new EnumerationOptions { RecurseSubdirectories=true, MaxRecursionDepth=3, IgnoreInaccessible=true, AttributesToSkip=FileAttributes.ReparsePoint }).Take(64)) {
                    string label=SaveSearch.ReadContainer(folder)?.Label; if(!String.IsNullOrWhiteSpace(label)) names.Add(label);
                }
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
            return names;
        }
        /// 32.0.15.9597 is what NVIDIA calls 595.97.
        internal static string DriverName(string version,string card) {
            if(version==null || !Number.IsMatch(version)) return null;
            string digits=version.Replace(".","");
            return card.Contains("NVIDIA",StringComparison.OrdinalIgnoreCase) && version.Count(c=>c=='.')==3 && digits.Length>=5 ? digits.Substring(digits.Length-5,3)+"."+digits.Substring(digits.Length-2)+" ("+version+")" : version;
        }
        static string Driver(string card) {
            try {
                using(var root=RegistryKey.OpenBaseKey(RegistryHive.LocalMachine,RegistryView.Registry64).OpenSubKey(@"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}"))
                    if(root!=null) foreach(string name in root.GetSubKeyNames().Where(n=>n.Length==4 && n.All(Char.IsDigit))) try {
                        using(var key=root.OpenSubKey(name)) if(key!=null && String.Equals((key.GetValue("DriverDesc") as string ?? "").Trim(),card,StringComparison.OrdinalIgnoreCase)) return key.GetValue("DriverVersion") as string;
                    } catch(System.Security.SecurityException) { }
            } catch(System.Security.SecurityException) { } catch(IOException) { } catch(UnauthorizedAccessException) { }
            return null;
        }
        static string Windows() {
            var v=Environment.OSVersion.Version; string name=v.Major!=10 ? v.Major+"."+v.Minor : v.Build>=22000 ? "11" : "10", shown=null;
            try { shown=Registry.GetValue(@"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion","DisplayVersion",null) as string; } catch(System.Security.SecurityException) { } catch(IOException) { }
            return "Windows "+name+(shown!=null && Regex.IsMatch(shown,@"^\w{4}\z") ? " "+shown : "")+", build "+v.Build;
        }
        /// The card the game itself chose, if its log says so; else the best one of this PC.
        internal static void Fill(CrashFacts facts,CrashScan log,CrashCleaner clean) {
            var pc=HardwareAdvisor.DetectLocal();
            string card=log.Adapter ?? (pc.GpuName=="Unknown GPU" ? null : pc.GpuName), memory=log.Adapter!=null ? log.Vram : pc.VramMiB>0 ? pc.VramMiB.ToString(CultureInfo.InvariantCulture) : null;
            if(card!=null) facts.Card=clean.Words(card,80)+(memory==null ? "" : ", "+memory+" MB")+", driver "+(DriverName(Driver(card),card) ?? "not known");
            if(pc.CpuName!="Unknown CPU") facts.Processor=clean.Words(pc.CpuName,80);
            long ram=GC.GetGCMemoryInfo().TotalAvailableMemoryBytes; if(ram>0) facts.Ram=Math.Max(1,Math.Round(ram/1073741824.0)).ToString(CultureInfo.InvariantCulture)+" GB";
            facts.Windows=Windows();
        }
        internal static string Duration(long ticks) {
            var t=TimeSpan.FromTicks(Math.Max(0,ticks));
            return t.TotalHours>=1 ? (int)t.TotalHours+" h "+t.Minutes+" min" : t.TotalMinutes>=1 ? (int)t.TotalMinutes+" min "+t.Seconds+" s" : t.Seconds+" s";
        }

        /// What Windows wrote of this run since its start. Null: nothing, or it may not be read.
        internal static CrashEvent WindowsEvent(CrashAsk ask) {
            try {
                string since=ask.Since.ToString("yyyy-MM-ddTHH:mm:ss.fffZ",CultureInfo.InvariantCulture);
                var query=new EventLogQuery("Application",PathType.LogName,"*[System[(EventID=1000 or EventID=1002) and TimeCreated[@SystemTime>='"+since+"']]]") { ReverseDirection=true };
                using(var reader=new EventLogReader(query)) for(int n=0;n<200;n++) using(var entry=reader.ReadEvent()) {
                    if(entry==null) return null;
                    var found=Read(entry.Id,entry.ProviderName,entry.Properties.Select(p=>p.Value).ToList(),ask); if(found!=null) return found;
                }
            } catch(EventLogException) { } catch(UnauthorizedAccessException) { } catch(IOException) { } catch(InvalidOperationException) { } catch(PlatformNotSupportedException) { }
            return null;
        }
        static long Whole(object value,bool hex) {
            switch(value) {
                case null: return -1;
                case string text: text=text.Trim(); if(text.StartsWith("0x",StringComparison.OrdinalIgnoreCase)) { text=text.Substring(2); hex=true; }
                    return Int64.TryParse(text,hex ? NumberStyles.AllowHexSpecifier : NumberStyles.None,CultureInfo.InvariantCulture,out long n) ? n : -1;
                default: try { return Convert.ToInt64(value,CultureInfo.InvariantCulture); } catch(InvalidCastException) { return -1; } catch(OverflowException) { return -1; } catch(FormatException) { return -1; }
            }
        }
        /// The number in the event, or without one the program's folder, and never the first run's.
        static bool Asked(IList<object> values,int pid,int path,CrashAsk ask) {
            long process=Whole(values[pid],true); if(ask.Process!=null) return process==ask.Process;
            return process>0 && process!=ask.Not && !String.IsNullOrEmpty(ask.Folder) && values.Count>path && (values[path] as string ?? "").Trim().StartsWith(ask.Folder.TrimEnd('\\')+"\\",StringComparison.OrdinalIgnoreCase);
        }
        internal static CrashEvent Read(int id,string provider,IList<object> values,CrashAsk ask) {
            if(values.Count==0 || !((values[0] as string) ?? "").StartsWith("larp",StringComparison.OrdinalIgnoreCase)) return null;
            if(id==1000 && provider=="Application Error" && values.Count>8 && Asked(values,8,10,ask)) {
                string module=Path.GetFileName((values[3] as string ?? "").Trim()); long code=Whole(values[6],true);
                return new CrashEvent { Module=Regex.IsMatch(module,@"^[\w.+-]{1,80}\z") && module!="unknown" ? module : null, Code=code<0 ? 0 : unchecked((uint)code) };
            }
            return id==1002 && provider=="Application Hang" && values.Count>2 && Asked(values,2,5,ask) ? new CrashEvent { Hang=true } : null;
        }
    }

    internal sealed partial class Launcher {
        // The tests put harmless stand-ins here: no test reads this PC's events, writes the
        // player's clipboard or opens a browser.
        internal static Func<CrashAsk,CrashEvent> CrashEvents=CrashPc.WindowsEvent;
        internal static TimeSpan CrashPatience=TimeSpan.FromSeconds(6);
        internal static Action<string> CrashClipboard=text=>Clipboard.SetDataObject(text,true,10,100);
        internal static Action<string> CrashOpen=target=>Process.Start(new ProcessStartInfo(target) { UseShellExecute=true })?.Dispose();
        /// The report in the window; null: none. Only used on the window's thread.
        CrashShown crash;
        internal CrashShown Crash { get { return crash; } }

        // ---- the run ---------------------------------------------------------------------------

        static readonly HashSet<string> CrashPrivate=new HashSet<string>(StringComparer.OrdinalIgnoreCase) { NameKey, Profile.DataBeforeKey, Profile.DataInPlaceKey, Profile.DataNotYetKey, Profile.NameInModsKey, "LARP_BENCHMARK" };
        /// What differs from a new profile, in the words of the Settings page. No folder, no name.
        internal static List<string> CrashSettings(Profile p,IEnumerable<Field> listed) {
            var fresh=new Profile(); var changed=new List<string>(); var clean=new CrashCleaner(CrashPc.Names(p,null));
            void Add(string name,string now,string was) { if(!String.Equals((now ?? "").Trim(),was,StringComparison.OrdinalIgnoreCase)) changed.Add(name+": "+(String.IsNullOrWhiteSpace(now) ? "empty" : Regex.IsMatch(now.Trim(),@"^[\w .,+()x:-]{1,40}\z") ? clean.Words(now,40) : "another value")); }
            void Switch(string name,bool now,bool was) { if(now!=was) changed.Add(name+": "+(now ? "on" : "off")); }
            Add("Console profile",p.Console,fresh.Console); Switch("Ray tracing",p.RayTracing,fresh.RayTracing); Add("Output resolution",p.Resolution,fresh.Resolution); Add("Upscaler",p.Upscaler,fresh.Upscaler); Add("Upscaling quality",p.Quality,fresh.Quality);
            Add("DLSS model preset",p.DlssPreset,fresh.DlssPreset); Switch("DLSS Ray Reconstruction",p.RayReconstruction,fresh.RayReconstruction); Add("Frame generation",p.FrameGen,fresh.FrameGen); Add("Frame generator",p.Generator,fresh.Generator);
            Add("Title frame cap",p.TitleCap,fresh.TitleCap); Add("Window mode",p.Display,fresh.Display);
            if(p.Monitor!=fresh.Monitor) changed.Add("Display: another one");
            Add("Stream budget (MiB)",p.StreamBudget,fresh.StreamBudget); Add("GPU budget (MiB)",p.CardBudget,fresh.CardBudget); Add("Pipeline warmup",p.Warmup,fresh.Warmup); Add("Texture eviction",p.MipEviction,fresh.MipEviction);
            Add("Lower texture detail when VRAM is full",p.TextureBrake,fresh.TextureBrake); Switch("Use more VRAM",p.SmallVramMargin,fresh.SmallVramMargin); Switch("Diagnostic mode",p.DiagnosticMode,fresh.DiagnosticMode);
            var known=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase); foreach(string key in fresh.Advanced.Keys) known[key]=""; foreach(var field in listed) known[field.Key]=field.Values ?? "";
            foreach(string key in p.Advanced.Keys.Concat(fresh.Advanced.Keys).Distinct(StringComparer.OrdinalIgnoreCase).Where(k=>!CrashPrivate.Contains(k) && VariableName.IsMatch(k)).OrderBy(k=>k,StringComparer.Ordinal)) {
                bool has=p.Advanced.TryGetValue(key,out string now), had=fresh.Advanced.TryGetValue(key,out string was);
                if(has && had && now==was) continue;
                // A variable this version does not know, or a value that could be a name or a folder: only that it is set.
                changed.Add(!known.TryGetValue(key,out string values) ? clean.Words(key,60)+" (not in the catalog)" : !has ? key+": cleared" : CrashTellable(now,values) ? key+"="+now.Trim() : key+" is set");
            }
            return changed;
        }
        static readonly Regex CrashNumber=new Regex(@"^[+-]?(?:0x[0-9a-f]{1,16}|\d{1,6}(?:[.x]\d{1,6})?[x%]?)\z",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant);
        /// A number, a switch, a log level, one letter, or a word the catalog itself gives for this
        /// variable. Anything else may be the player's own word: many variables take a path and the
        /// catalog does not say so of each.
        static bool CrashTellable(string value,string values) {
            value=(value ?? "").Trim(); if(!PlainValue.IsMatch(value)) return false;
            return value.Length==1 || CrashNumber.IsMatch(value) || (values+" on off true false yes no auto trace debug info warn error").Split(new[]{ ' ',',',';','(',')','/','|','<','>','*' },StringSplitOptions.RemoveEmptyEntries).Contains(value,StringComparer.OrdinalIgnoreCase);
        }
        CrashSession CrashStarted(Process process,string log) {
            // Whatever goes wrong here must not end a game that has just been started.
            try {
                bool trial=Path.GetFileName(log).StartsWith("liveleek-benchmark-",StringComparison.Ordinal) && benchmarkFolder!=null;
                var session=new CrashSession { Version=BuildIdentity.Version, Process=process.Id, Started=DateTime.UtcNow.Ticks, Owner=Environment.ProcessId, Log=log, ModsOn=!trial && profile.ModsEnabled, Diagnostic=profile.DiagnosticMode };
                try { session.Started=process.StartTime.ToUniversalTime().Ticks; } catch(InvalidOperationException) { } catch(System.ComponentModel.Win32Exception) { }
                using(var me=Process.GetCurrentProcess()) session.OwnerStarted=me.StartTime.ToUniversalTime().Ticks;
                if(trial) session.Benchmark=Path.GetDirectoryName(benchmarkFolder);
                session.Data=Path.Combine(trial ? Path.Combine(session.Benchmark,"title") : install.Data(profile),SavesTitle());
                process.StartInfo.Environment.TryGetValue("LARP_LOG",out string level); session.Quiet=!String.IsNullOrWhiteSpace(level) && !Regex.IsMatch(level.Trim(),"^(info|debug|trace)\\z",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant);
                session.Settings=CrashSettings(profile,install.EnvFields);
                if(session.ModsOn) { var p=Mods.Active; if(p!=null) { var clean=new CrashCleaner(CrashPc.Names(profile,null)); session.Mods=p.Mods.Where(m=>m.Enabled).Select(m=>clean.Words(m.Name ?? m.Id,50)).Where(n=>n.Length>0).Take(100).ToList(); } }
                session.Save(install); return session;
            } catch(Exception e) when(!(e is OutOfMemoryException)) { return null; }
        }
        /// On the thread that waited for the game: what goes away when a benchmark cleans up is read
        /// first. What it returns judges the run, and may take some seconds.
        Action CrashEnded(CrashSession session,int code) {
            if(session==null) return ()=>{ };
            session.Code=code; session.Ended=DateTime.UtcNow.Ticks;
            session.Stopped=session.Benchmark!=null && Interlocked.Read(ref benchmarkStopped)!=0;
            session.Save(install);
            string entries=CrashEntries(session,session.Process,new DateTime(session.Started,DateTimeKind.Utc)); var names=CrashNames(session);
            return ()=>CrashConsider(session,entries,names);
        }
        /// This run's lines in crashes.log. A benchmark's file is moved to its results folder before the
        /// copied data goes away (BenchmarkRun.KeepCrash), and is looked for there too.
        static string CrashEntries(CrashSession session,int? process,DateTime since) {
            string found=CrashScan.Entries(Path.Combine(session.Data ?? "","crashes.log"),process,since);
            return found ?? (session.Benchmark==null ? null : CrashScan.Entries(Path.Combine(session.Benchmark,"results","crashes.log"),process,since));
        }
        /// The names a report must not hold, read while the run's folder is there: the names of its
        /// saves go with it. A benchmark's come from the player's own saves, so those are read too.
        List<string> CrashNames(CrashSession session) {
            try {
                var names=CrashPc.Names(profile,session.Data==null ? null : Path.Combine(session.Data,"saves"));
                if(session.Benchmark!=null) names.AddRange(CrashPc.Names(profile,Path.Combine(install.Data(profile),SavesTitle(),"saves")));
                return names;
            } catch(Exception e) when(!(e is OutOfMemoryException)) { return null; }   // then there is no report: better none than one with a name in it
        }
        /// At a start of the launcher, on a thread of its own, in both windows.
        internal void AtStart() { var judge=CrashAtStart(); BenchmarkRun.Tidy(install,profile); BenchmarkSave.Tidy(install); judge?.Invoke(); }
        /// At a start of the launcher: a run whose end no launcher has judged. As above.
        internal Action CrashAtStart() {
            var session=CrashSession.Load(install);
            if(session==null) return null;
            using(var me=Process.GetCurrentProcess()) {
                if(session.Owner!=me.Id) { using(var owner=CrashSession.Alive(session.Owner,session.OwnerStarted)) if(owner!=null) return null; }   // another launcher waits for it
                session.Owner=me.Id; session.OwnerStarted=me.StartTime.ToUniversalTime().Ticks;
            }
            var started=new DateTime(session.Started,DateTimeKind.Utc);
            if(session.Code==null) {
                session.Cut=true;
                var game=CrashSession.Alive(session.Process,session.Started);
                if(game!=null) {
                    // Still being played. Its end is waited for on a thread of its own.
                    session.Save(install);
                    new Thread(()=> {
                        using(game) {
                            try { var held=game.SafeHandle; game.WaitForExit(); session.Code=game.ExitCode; } catch(InvalidOperationException) { } catch(System.ComponentModel.Win32Exception) { return; }
                        }
                        session.Ended=DateTime.UtcNow.Ticks; CrashConsider(session,CrashEntries(session,session.Process,started),CrashNames(session));
                        // A benchmark's copies stayed while it ran.
                        BenchmarkRun.Tidy(install,profile);
                    }) { IsBackground=true, Name="waits for the game" }.Start();
                    return null;
                }
            }
            // Before it is looked at: whatever happens now, it is offered once.
            string entries=CrashEntries(session,session.Process,started); var names=CrashNames(session);
            CrashSession.Forget(install);
            return ()=>CrashConsider(session,entries,names);
        }
        void CrashConsider(CrashSession session,string entries,List<string> names) {
            CrashShown shown=null;
            try {
                // A benchmark that finished, or that had said its last word when it was ended from outside
                // (BenchmarkTick does that to a game that stays open), did not crash.
                var trial=session.Benchmark==null ? null : new BenchmarkRun { Folder=session.Benchmark }.ReadResult(0,false);
                if(names!=null && !session.Stopped && !(trial!=null && (trial.finished || trial.over && session.Code==-1))) shown=CrashMake(session,entries,names);
            }
            catch(Exception e) when(!(e is OutOfMemoryException)) { }   // a report is a help; its failure is no second crash
            if(shown==null) { CrashDrop(session); return; }
            // Without a window the session's file stays, and the next start offers it.
            try { if(!IsDisposed && IsHandleCreated) BeginInvoke(new Action(()=>{ CrashDrop(session); CrashShow(shown); })); } catch(InvalidOperationException) { }
        }
        /// Not the file of a game that was started meanwhile.
        void CrashDrop(CrashSession session) { var there=CrashSession.Load(install); if(there!=null && there.Process==session.Process && there.Started==session.Started) CrashSession.Forget(install); }

        CrashShown CrashMake(CrashSession session,string entries,List<string> names) {
            var started=new DateTime(session.Started,DateTimeKind.Utc);
            var run=new CrashCase { Code=session.Code, Detached=session.Cut || session.Code==null, ModsOn=session.ModsOn, Diagnostic=session.Diagnostic, Quiet=session.Quiet, Log=CrashScan.Read(session.Log) };
            // After a restart it is the second game that ended. Not every restart tells its number.
            var ask=new CrashAsk { Process=session.Process, Since=started };
            if(run.Log.Relaunched) {
                ask=new CrashAsk { Process=run.Log.RestartPid, Not=session.Process, Folder=install.Bin, Since=run.Log.RestartAt ?? started };
                entries=CrashEntries(session,ask.Process,ask.Since);
            }
            if(entries!=null) run.Entry=CrashScan.Text(entries);
            if(CrashJudge.WantsEvent(run)) {
                // Windows writes it some seconds after the end. An older one is there already.
                bool past=session.Ended==0 || DateTime.UtcNow.Ticks-session.Ended>TimeSpan.TicksPerMinute;
                for(long end=Environment.TickCount64+(past ? 0 : (long)CrashPatience.TotalMilliseconds);;) {
                    run.Event=CrashEvents(ask);
                    if(run.Event!=null || Environment.TickCount64>=end) break;
                    Thread.Sleep(Math.Min(750,(int)Math.Max(1,end-Environment.TickCount64)));
                }
            }
            var verdict=CrashJudge.Judge(run);
            if(verdict==null) return null;
            var clean=new CrashCleaner(names);
            var facts=new CrashFacts { Version=session.Version ?? "", Benchmark=session.Benchmark!=null, ModsOn=session.ModsOn, Settings=session.Settings, Mods=session.Mods, Build=run.Log.Build ?? "" };
            // Without a profile of mods the game looks in its own folders: what it loaded is in the log.
            if(facts.ModsOn && facts.Mods.Count==0) facts.Mods=run.Log.Mods.Select(m=>clean.Words(m,50)).Where(m=>m.Length>0).Distinct(StringComparer.OrdinalIgnoreCase).ToList();
            CrashPc.Fill(facts,run.Log,clean);
            facts.Ran=session.Ended==0 ? "" : CrashPc.Duration(session.Ended-session.Started)+(run.Log.Info && !run.Log.Picture && run.Log.Problem==null && !run.Log.Relaunched && !run.Detached ? ", no picture yet" : "");
            string folder=Path.GetDirectoryName(session.Log), name="crash-report-"+DateTime.Now.ToString("yyyyMMdd-HHmmss",CultureInfo.InvariantCulture)+".txt", full=CrashText.Full(run,verdict,facts,clean);
            try { Install.Write(Path.Combine(folder,name),full.Replace("\n",Environment.NewLine)); facts.File=name; } catch(IOException) { } catch(UnauthorizedAccessException) { }
            return new CrashShown { Id=session.Process+"-"+session.Started, What=clean.Words(verdict.What,300), Reason=clean.Words(verdict.Told,500), Known=verdict.Known, Advice=verdict.Advice.ToArray(), Benchmark=facts.Benchmark, Run=session.Benchmark==null ? null : Path.GetFileName(session.Benchmark),
                Full=full, Short=CrashText.Short(run,verdict,facts,clean,CrashLinks.FluxerLimit), File=facts.File, Folder=folder };
        }

        /// For the tests: a harmless program in the game's place.
        internal void CrashTry(ProcessStartInfo start) { StartGame(start,"liveleek-",null); }
        /// For the preview pictures.
        internal void CrashSample(CrashShown shown) { crash=shown; }

        // ---- the window ------------------------------------------------------------------------

        /// The classic window's report. Only one: its buttons act on `crash`.
        internal CrashWindow CrashOpened;
        /// The tests show no window.
        internal static Action<Form,IWin32Window> CrashForm=(window,owner)=>window.Show(owner);
        internal void CrashShow(CrashShown shown) {
            // Closed first, as its own Close button does it: that takes its report away, not the new one.
            CrashOpened?.Close(); CrashOpened=null;
            crash=shown;
            if(shown.Run!=null && benchmarkResult!=null && benchmarkResult.id==shown.Run) AdviceNone();
            message.Text="The game did not end well. "+shown.What;
            if(!webBackend) {
                if(WindowState==FormWindowState.Minimized && !Running) WindowState=FormWindowState.Normal;
                var window=CrashOpened=new CrashWindow(this,shown); window.FormClosed+=(s,e)=> { if(CrashOpened==window) CrashOpened=null; window.Dispose(); }; CrashForm(window,this); return;
            }
            if(!Running && WebWindowHandle!=IntPtr.Zero && WindowIsMinimized(WebWindowHandle)) WindowShow(WebWindowHandle,9);
            Push();
        }
        void CrashNote(string text,bool bad) { crash.Note=text; crash.NoteBad=bad; }
        bool CrashCopy(string text) {
            try { CrashClipboard(text.Replace("\r\n","\n").Replace("\n",Environment.NewLine)); return true; }
            catch(ExternalException) { CrashNote("Another program is using the clipboard. Press the button again, or select the text and press Ctrl+C.",true); return false; }
        }
        /// The texts are as the player left them. Every way out of the launcher is a button here.
        internal void CrashAct(string action,bool brief,string full,string shorter) {
            if(crash==null) return;
            full=(full ?? crash.Full).Replace("\r\n","\n"); shorter=(shorter ?? crash.Short).Replace("\r\n","\n");
            if(full.Length>200000 || shorter.Length>200000) throw new ArgumentException("Input too long.");
            // The file beside the logs is what was read and changed, not the first text.
            if(full!=crash.Full && crash.File.Length>0) try { Install.Write(Path.Combine(crash.Folder,crash.File),full.Replace("\n",Environment.NewLine)); } catch(IOException) { } catch(UnauthorizedAccessException) { }
            if(action=="close") { crash=null; return; }
            crash.Full=full; crash.Short=shorter; CrashNote("",false);
            try {
                switch(action) {
                    case "copy": if(CrashCopy(brief ? shorter : full)) CrashNote("Copied. Nothing has been sent.",false); break;
                    case "github": if(CrashCopy(full)) { CrashOpen(CrashLinks.Issue); CrashNote("The full report is copied. Click the box “Crash report” on the page in your browser and paste it there with Ctrl+V.",false); } break;
                    case "fluxer":
                        if(shorter.Length>CrashLinks.FluxerLimit) { CrashNote("The short report is "+(shorter.Length-CrashLinks.FluxerLimit)+" characters too long for a Fluxer message. Shorten it first.",true); break; }
                        if(CrashCopy(shorter)) { CrashOpen(CrashLinks.Fluxer); CrashNote("The short report is copied. Paste it into a message with Ctrl+V."+(crash.File.Length>0 ? " The full one is "+crash.File+" in the logs folder." : ""),false); }
                        break;
                    case "logs":
                        if(!Directory.Exists(crash.Folder)) { CrashNote("The logs folder is not there any more.",true); break; }
                        CrashOpen(crash.Folder); break;
                    default: throw new ArgumentException("Unknown crash action.");
                }
            } catch(System.ComponentModel.Win32Exception) { CrashNote(action=="logs" ? "The folder could not be opened." : "The browser could not be opened. The report is copied. The address is "+(action=="github" ? CrashLinks.Issue : CrashLinks.Fluxer),true); }
        }
        void WebCrash(JsonElement request) {
            Func<string,string> given=name=>request.TryGetProperty(name,out var v) && v.ValueKind==JsonValueKind.String ? v.GetString() : null;
            CrashAct(given("action"),given("form")=="brief",given("full"),given("brief"));
        }
        object CrashView() {
            return crash==null ? null : new { id=crash.Id, what=crash.What, reason=crash.Reason, known=crash.Known, advice=crash.Advice, benchmark=crash.Benchmark,
                full=crash.Full, brief=crash.Short, limit=CrashLinks.FluxerLimit, file=crash.File, note=crash.Note, bad=crash.NoteBad, asks=new[]{ CrashText.Where, CrashText.Again }, fill=CrashText.FillIn, undo=AdviceStill() };
        }
    }

    /// The same for the classic window (--legacy-ui), which has no page.
    internal sealed class CrashWindow : Form {
        internal readonly TextBox Report; readonly RadioButton full, brief; readonly Label note;
        string[] texts;
        internal CrashWindow(Launcher launcher,CrashShown shown) {
            Text="The game did not end well"; AutoScaleMode=AutoScaleMode.Dpi; ClientSize=new Size(760,560); MinimumSize=new Size(640,480); StartPosition=FormStartPosition.CenterParent;
            BackColor=Theme.Base; ForeColor=Theme.Text; Font=Theme.Font(9.5f); ShowInTaskbar=false; MinimizeBox=false; KeyPreview=true; Padding=new Padding(18);
            texts=new[]{ shown.Full, shown.Short };
            Func<string,Label> words=text=>new Label { Text=text, Dock=DockStyle.Top, AutoSize=true, MaximumSize=new Size(720,0), Padding=new Padding(0,0,0,8), UseMnemonic=false };
            Report=new TextBox { Multiline=true, ScrollBars=ScrollBars.Vertical, Dock=DockStyle.Fill, Text=Show(texts[0]), BackColor=Theme.Input, ForeColor=Theme.Text, AccessibleName="Report text. You can change it.", AcceptsReturn=true, MaxLength=100000 };
            full=new RadioButton { Text="&Full report, for GitHub", Checked=true, AutoSize=true }; brief=new RadioButton { Text="&Short report, for Fluxer", AutoSize=true };
            note=new Label { Dock=DockStyle.Bottom, AutoSize=true, MaximumSize=new Size(720,0), Padding=new Padding(0,8,0,0), UseMnemonic=false, AccessibleRole=AccessibleRole.Alert };
            EventHandler swap=(s,e)=> { if(((RadioButton)s).Checked) { texts[full.Checked ? 1 : 0]=Report.Text; Report.Text=Show(texts[full.Checked ? 0 : 1]); } };
            full.CheckedChanged+=swap; brief.CheckedChanged+=swap;
            var choose=new FlowLayoutPanel { Dock=DockStyle.Top, AutoSize=true }; choose.Controls.Add(full); choose.Controls.Add(brief);
            var buttons=new FlowLayoutPanel { Dock=DockStyle.Bottom, AutoSize=true, Padding=new Padding(0,8,0,0) };
            foreach(var (text,action) in new[]{ ("&Copy report","copy"),("Open &GitHub issue","github"),("Open Flu&xer","fluxer"),("Open &logs folder","logs"),("Close","close") }) {
                var button=new Button { Text=text, AutoSize=true, FlatStyle=FlatStyle.Flat, Margin=new Padding(0,0,8,4) }; string what=action;
                button.Click+=(s,e)=> {
                    if(what=="close") { Close(); return; }
                    if(what=="fluxer") brief.Checked=true; else if(what=="github") full.Checked=true;
                    texts[full.Checked ? 0 : 1]=Report.Text; launcher.CrashAct(what,brief.Checked,texts[0],texts[1]); note.Text=launcher.Crash?.Note ?? "";
                };
                if(what=="close") CancelButton=button; buttons.Controls.Add(button);
            }
            Controls.Add(Report); Controls.Add(choose);
            Controls.Add(words("Read the text before you post it. Names and folders were taken out, but only you can see what is private. Nothing is sent by itself."));
            foreach(string advice in shown.Advice.Reverse()) Controls.Add(words("- "+advice));
            Controls.Add(words(shown.Reason)); var first=words(shown.What); first.Font=Theme.Font(12,true); Controls.Add(first);
            Controls.Add(note); Controls.Add(buttons);
            Theme.Fit(this);
            FormClosed+=(s,e)=>launcher?.CrashAct("close",false,null,null);
        }
        /// `--preview <picture> CrashReport150`: with a made-up report, as on a screen with 150 % scaling.
        internal static void Preview(string path) {
            var shown=new CrashShown { Id="sample", What="The game stopped by itself", Reason="The graphics card stopped answering, and Windows restarted its driver (0x887A0006).",
                Advice=new[]{ "Update the graphics driver, or go back one version if this began with an update.", "Take off any overclock of the graphics card or its memory, then play again for a while and see whether it comes back." }, Full="Liveleek "+BuildIdentity.Version+"\n\nWhat happened: a sample.\nLog:\nline 1\nline 2", Short="A sample." };
            using(var window=new CrashWindow(null,shown)) {
                window.StartPosition=FormStartPosition.Manual; window.ShowInTaskbar=false; window.Location=new Point(-20000,-20000);
                window.Show(); Application.DoEvents();
                using(var image=new Bitmap(window.Width,window.Height)) { window.DrawToBitmap(image,new Rectangle(Point.Empty,window.Size)); image.Save(path); }
            }
        }
        static string Show(string text) { return text.Replace("\r\n","\n").Replace("\n",Environment.NewLine); }
    }
}
