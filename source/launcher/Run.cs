using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Windows.Forms;

namespace Liveleek {
    internal sealed partial class Launcher {
        void Launch() {
            Apply(()=>{
                if(Running || benchmark!=null) return;
                foreach(string name in Install.RuntimeProcesses)
                foreach(Process existing in Process.GetProcessesByName(name)) {
                    using(existing) {
                        if(!existing.HasExited) throw new InvalidOperationException("Close the current LARP session before launching another.");
                    }
                }
                RefuseBrokenSaves();
                install.PlaceCompatRuntime();
                PrepareMods();
                if(profile.ModsEnabled) {
                    var companions=Mods.ActiveCompanions();
                    var handoff=companions.FirstOrDefault(x=>x.Mode=="handoff");
                    if(handoff!=null) {
                        StartCompanion(install,profile,Mods.Active,Mods.Store,handoff,false)?.Dispose();
                        activityText="Started "+handoff.Name+(handoff.Isolate ? " cleanly (single-player mods isolated)." : " (mod profile prepared for co-op).");
                        message.Text=activityText;
                        return;
                    }
                    var started=new List<Process>();
                    foreach(var comp in companions.Where(x=>x.Mode=="before")) {
                        var p=StartCompanion(install,profile,Mods.Active,Mods.Store,comp,true);
                        if(p!=null && comp.CloseWithGame) started.Add(p);
                        else p?.Dispose();
                    }
                    if(companions.Any(x=>x.Mode=="before")) System.Threading.Thread.Sleep(1200);
                    companionChildren=started;
                }
                var start=install.StartInfo(profile);
                if(profile.ModsEnabled && Mods.Active!=null) Mods.Store.Began(Mods.Active);
                StartGame(start,"liveleek-",null);
                if(webBackend) webMinimizeRequested=true; else WindowState=FormWindowState.Minimized;
            });
        }
        List<Process> companionChildren;
        internal void LaunchModTool(string id,bool installer) {
            // The game has the profile's files open: what changed since waits for the next start.
            if(!installer && !Mods.GameRuns) PrepareMods();
            var tool=Mods.ResolveTool(id,installer);
            if(installer) {
                Process.Start(new ProcessStartInfo(tool.ExePath) { WorkingDirectory=Path.GetDirectoryName(tool.ExePath), UseShellExecute=true })?.Dispose();
                activityText="Opened installer for "+tool.Name+".";
            } else {
                var app=Mods.ActiveCompanions().FirstOrDefault(x=>x.Id==id) ?? throw new InvalidOperationException(tool.Name+" is not installed as a companion app.");
                StartCompanion(install,profile,Mods.Active,Mods.Store,app,false)?.Dispose();
                activityText="Started "+tool.Name+".";
            }
            message.Text=activityText;
        }
        /// How a companion app is started, by the window and by --play alike.
        internal static ProcessStartInfo CompanionStart(Install install,Profile profile,ModProfile active,ModStore store,ModStore.CompanionEntry app) {
            if(String.IsNullOrEmpty(app.ExePath) || !File.Exists(app.ExePath)) throw new FileNotFoundException("Companion executable is missing: "+app.ExePath);
            var psi=new ProcessStartInfo(app.ExePath) { WorkingDirectory=Path.GetDirectoryName(app.ExePath), UseShellExecute=false };
            var env=psi.EnvironmentVariables;
            // Multiplayer launchers (6MP, Sawgrass, VI:MP, Brokestar) manage their own server-verified
            // files: menus and scripts of the profile could conflict with them, or get the player kicked.
            string live=app.Isolate ? null : store.LiveFor(profile.ModProfile);
            if(String.IsNullOrEmpty(live)) env.Remove("LARP_MOD_PROFILE"); else env["LARP_MOD_PROFILE"]=live;
            // With a profile the runtime looks in no shared mods folder, and a co-op launcher pointed at
            // Liveleek (larp-coop) puts its own mod in bin\mods, perhaps only after this start.
            if(app.Coop && !String.IsNullOrEmpty(live) && (!env.ContainsKey("LARP_MODS_DIR") || String.IsNullOrEmpty(env["LARP_MODS_DIR"]))) env["LARP_MODS_DIR"]=Path.Combine(install.Bin,"mods");
            if(!String.IsNullOrEmpty(install.Runtime)) env["LIVELEEK_RUNTIME_EXE"]=install.Runtime;
            string playerName=UsableName(profile);
            if(profile.ModsEnabled && profile.NameInMods && !String.IsNullOrEmpty(playerName)) {
                env[NameKey]=playerName;
                foreach(var pair in ModNames.Environment(active,playerName)) env[pair.Key]=pair.Value;
            }
            try {
                string gameExe=install.GameExe(profile);
                if(!String.IsNullOrEmpty(gameExe)) env["LARP_GAME_DIR"]=Path.GetDirectoryName(gameExe);
            } catch { }
            return psi;
        }
        internal static Process StartCompanion(Install install,Profile profile,ModProfile active,ModStore store,ModStore.CompanionEntry app,bool skipIfRunning) {
            var psi=CompanionStart(install,profile,active,store,app);
            return skipIfRunning && Process.GetProcessesByName(Path.GetFileNameWithoutExtension(app.ExePath)).Length>0 ? null : Process.Start(psi);
        }
        /// Closes the apps that go with the game.
        internal static void CloseCompanions(List<Process> apps) {
            foreach(var app in apps) { try { if(!app.HasExited) { app.CloseMainWindow(); if(!app.WaitForExit(3000)) app.Kill(); } } catch { } finally { app.Dispose(); } }
        }
        /// A program that the game started can outlive it and hold its output open. Play goes on writing
        /// that down; the benchmark waits this long for it.
        internal static TimeSpan OutputPatience=TimeSpan.FromSeconds(3);
        /// Starts the game, writes its output to a log and says when it has ended. `ended` (the
        /// benchmark's) runs on another thread with the exit code as soon as the process is gone;
        /// what it returns runs on the window's thread.
        void StartGame(ProcessStartInfo start,string log,Func<int,Action> ended) {
                targetScreen=profile.Monitor; targetBorderless=profile.Display=="borderless"; positioned=false;
                string path=Path.Combine(install.Logs(profile),log+DateTime.Now.ToString("yyyyMMdd-HHmmss-fff")+".log");
                var writer=new StreamWriter(new FileStream(path,FileMode.CreateNew,FileAccess.Write,FileShare.ReadWrite),
                    new System.Text.UTF8Encoding(false),32*1024);
                var process=new Process { StartInfo=start };
                var gate=new object();
                long characters=0;
                bool capped=false, logDirty=false, logClosed=false;
                // Past the limit the file is left alone and the newest lines are kept here, so that
                // the end of a long session (a crash's lines among them) is still written when the
                // game ends. Before 1.3.57 everything past the limit was lost.
                const long TailLimit=4L*1024*1024;
                var tail=new Queue<string>();
                long tailCharacters=0, tailDropped=0;
                bool tailing=false;
                var drained=new System.Threading.CountdownEvent(2);
                // The pipe readers share a lock. Buffer bursts so neither
                // reader flushes the file on every line it drains.
                var flushTimer=new System.Threading.Timer(_=>{
                    lock(gate) {
                        if(logClosed || !logDirty) return;
                        try { writer.Flush(); }
                        catch(IOException) { capped=true; }
                        logDirty=false;
                    }
                },null,System.Threading.Timeout.Infinite,System.Threading.Timeout.Infinite);
                Action<string> closeLog=last=>{
                    flushTimer.Dispose();
                    lock(gate) {
                        if(logClosed) return;
                        logClosed=true;
                        try {
                            if(tailing && !capped) {
                                writer.WriteLine("Liveleek capture: "+tailDropped+" characters after the limit are not kept; the newest "+tailCharacters+" follow.");
                                foreach(string line in tail) writer.WriteLine(line);
                            }
                            if(last!=null && !capped) writer.WriteLine(last);
                        } catch(IOException) { }
                        tail.Clear();
                        try { writer.Dispose(); }
                        catch(IOException) { }
                    }
                };
                DataReceivedEventHandler receive=(s,e)=>{
                    if(e.Data==null) { drained.Signal(); return; } // one of the two has ended
                    lock(gate) {
                        if(capped || logClosed) return;
                        if(tailing) {
                            tail.Enqueue(e.Data); tailCharacters+=e.Data.Length+2;
                            while(tailCharacters>TailLimit && tail.Count>1) {
                                long gone=tail.Dequeue().Length+2; tailCharacters-=gone; tailDropped+=gone;
                            }
                            return;
                        }
                        try {
                            writer.WriteLine(e.Data);
                            logDirty=true;
                            characters+=e.Data.Length+2;
                            if(characters>=32L*1024*1024) {
                                writer.WriteLine("Liveleek capture reached its 32-million-character limit. The newest 4 million characters after it are written when the game ends.");
                                tailing=true;
                            }
                        } catch(IOException) { capped=true; }
                    }
                };
                process.OutputDataReceived+=receive;
                process.ErrorDataReceived+=receive;
                try {
                    writer.WriteLine("Liveleek "+BuildIdentity.Version+" · "+ConsoleName(profile.Console)+" · RT "+(profile.RayTracing?"on":"off")+
                        " · "+install.Output(profile)+" · "+Install.RateLine(profile)+
                        (install.ThreadsLowered(profile) ? " · "+Install.AsyncThreads+" recording threads, because asynchronous compute is on" : ""));
                    writer.Flush();
                    if(!process.Start()) throw new InvalidOperationException("Windows could not start LARP.");
                    process.BeginOutputReadLine(); process.BeginErrorReadLine();
                    flushTimer.Change(1000,1000);
                } catch {
                    closeLog(null); process.Dispose(); throw;
                }
                child=process;
                logFile=path;
                // 1.3.58: how the run ends is judged, and a crash gets a report (CrashWindow.cs).
                var session=CrashStarted(process,path);
                System.Threading.Tasks.Task.Run(()=>{
                    if(ended==null) process.WaitForExit();
                    else { while(!process.WaitForExit(Int32.MaxValue)) { } drained.Wait(OutputPatience); }
                    int code=process.ExitCode;
                    closeLog("Liveleek capture: the game's process ended with code "+code+" ("+CrashJudge.Hex(code)+").");
                    var toClose=companionChildren; companionChildren=null;
                    if(toClose!=null) CloseCompanions(toClose);
                    Action judge=CrashEnded(session,code);
                    Action then=ended==null ? null : ended(code);
                    if(!IsDisposed && IsHandleCreated)
                        BeginInvoke(new Action(()=>{
                            activityText="LARP exited with code "+process.ExitCode+"."+(modsNote==null ? "" : " "+modsNote);
                            if(child==process) child=null;
                            if(then!=null) then();
                            process.Dispose(); UpdateStatus(); RefreshLog();
                            message.Text=activityText; // last: RefreshLog clears the line
                            if(then!=null) Push();
                        }));
                    else process.Dispose();
                    judge();
                });
        }
        void Tick(object sender,EventArgs args) {
            BenchmarkTick();
            if(Running && !positioned) {
                child.Refresh();
                IntPtr window=child.MainWindowHandle;
                if(window!=IntPtr.Zero) {
                    Screen screen=Screen.AllScreens.FirstOrDefault(s=>s.DeviceName==targetScreen) ?? Screen.PrimaryScreen;
                    Rectangle display=targetBorderless ? screen.Bounds : screen.WorkingArea;
                    NativeRect rect;
                    if(targetBorderless) positioned=SetWindowPos(window,IntPtr.Zero,display.X,display.Y,display.Width,display.Height,0x14);
                    else if(GetWindowRect(window,out rect)) {
                        int x=display.X+Math.Max(0,(display.Width-(rect.Right-rect.Left))/2);
                        int y=display.Y+Math.Max(0,(display.Height-(rect.Bottom-rect.Top))/2);
                        positioned=SetWindowPos(window,IntPtr.Zero,x,y,0,0,0x15);
                    }
                }
            }
        }
        internal int PreviewScale;
        /// The window as on a screen with another scaling: every font and every size by that factor.
        /// (Windows cannot be asked for it: the message it sends changes no font while the screen stays.)
        void ScaleForPreview(int dpi) {
            float by=dpi/(float)DeviceDpi;
            void Fonts(Control at) { foreach(Control c in at.Controls) { Fonts(c); c.Font=new Font(c.Font.FontFamily,c.Font.Size*by,c.Font.Style); } }
            SuspendLayout(); Fonts(this); if(Fallback!=null) Fallback.TestDpi=dpi; Scale(new SizeF(by,by)); ResumeLayout(true);
        }
        internal void Preview(string path,string tab) {
            CreateControl();
            Location=new Point(-20000,-20000);
            Show();
            if(PreviewScale>0) ScaleForPreview(PreviewScale*96/100);
            ShowPage(tab);
            Application.DoEvents();
            using(var image=new Bitmap(ClientSize.Width,ClientSize.Height)) {
                DrawToBitmap(image,new Rectangle(Point.Empty,ClientSize));
                image.Save(path,System.Drawing.Imaging.ImageFormat.Png);
            }
            Close();
        }
    }
    internal static class Program {
        [System.Runtime.InteropServices.DllImport("kernel32.dll")] static extern uint SetErrorMode(uint mode);
        [STAThread]
        static int Main(string[] args) {
            try {
                // From the classic window's "Open the full launcher": first that window is gone.
                bool opened=args.Length==3 && args[0]==FullSetup.OpenArgument;
                if(opened) { if(!FullSetup.OldGone(args[1],args[2],TimeSpan.FromSeconds(30))) return 0; args=new string[0]; }
                var stopped=FullSetup.ClassicAfter(args);
                if(stopped!=null) args=new string[0];
                if((args.Length==5 || (args.Length==6 && args[5]=="--reopen")) && args[0]=="--apply-liveleek-update")
                    return UpdateWindow.ApplyAndWait(args[1],args[2],args[3],Int32.Parse(args[4]),args.Length==6);
                if(args.Length==2 && args[0]=="--wordmark") {
                    using(var image=new Bitmap(1160,238))
                    using(var graphics=Graphics.FromImage(image)) {
                        graphics.Clear(Theme.Base);
                        Theme.Logo(graphics,new Rectangle(34,29,1092,180));
                        image.Save(args[1],System.Drawing.Imaging.ImageFormat.Png);
                    }
                    return 0;
                }
                var install=new Install(Install.Discover(AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\','/')));
                // The runtime also answers the wizard and the setup page before a game start; a copy
                // that fails here is tried again, and said, at the start of the game.
                try { install.PlaceCompatRuntime(); } catch(IOException) { } catch(UnauthorizedAccessException) { }
                if(args.Length==2 && (args[0]=="--self-test" || args[0]=="--classic-self-test" || args[0]=="--web-self-test" || args[0]=="--web-preview" || args[0]=="--fallback-test" || args[0]=="--fallback-window-test" || args[0]=="--full-window-test" || args[0]=="--preview")) {
                    ViseBridge.SuppressRegistration=true;
                    // The tests' programs are text files. Windows may show a box for one and wait for someone to
                    // press OK; so it only answers that the file cannot be started.
                    SetErrorMode(1);
                }
                if(args.Length==2 && args[0]=="--self-test") { Test(install,args[1]); return 0; }
                string temporary=TemporaryFolder.Ready(install);
                string zoom=args.FirstOrDefault(x=>x.StartsWith("--zoom=")); int percent;
                if(zoom!=null && Int32.TryParse(zoom.Substring(7),out percent) && percent>=50 && percent<=400) Theme.Zoom=percent/100f;
                TemporaryFolder.Styles();
                if(TemporaryFolder.None && args.Length==0) args=new[]{"--legacy-ui"};
                if(args.Length==2 && args[0]=="--classic-self-test") { File.WriteAllText(args[1],ClassicTests.Run(Path.GetDirectoryName(Path.GetFullPath(args[1])))); return 0; }
                Application.SetCompatibleTextRenderingDefault(false);
                if(args.Length==2 && args[0]=="--web-self-test") { WebBridgeTests.Run(args[1]); return 0; }
                // Asks GitHub for the real file; not part of the other tests, which need no network.
                if(args.Length==2 && args[0]=="--bench-save-real") { BenchmarkSaveTests.Real(args[1]); return 0; }
                if(args.Length==2 && args[0]=="--bench") { Bench.Dispatch(args[1]); return 0; }
                if(args.Length==2 && args[0]=="--fallback-test") { FallbackTests.Alone(args[1]); return 0; }
                if(args.Length==2 && (args[0]=="--fallback-window-test" || args[0]=="--full-window-test")) { FallbackTests.RealWindow(args[1],args[0]=="--full-window-test"); return 0; }
                if(args.Length==2 && args[0]=="--web-preview") { WebPreview.Write(args[1]); return 0; }
                var p=install.Load(out string notice);
                // It writes another program's files: no fault there stops this start.
                if(!(args.Length>=2 && args[0]=="--preview")) try { ViseBridge.Sync(install,p); } catch(Exception e) when(!(e is OutOfMemoryException)) { }
                // Direct headless launch used by VISE Manager's PLAY.cmd (and shortcuts): prepares the
                // active mod profile + dynamic multiplayer names + Liveleek settings and starts larp.exe.
                // Falls through to open the Liveleek window, with the reason, when it cannot start.
                if((args.Length==1 || (args.Length==2 && args[1]=="--direct")) && args[0]=="--play") {
                    if(QuickPlay(install,p,args.Length==2,out string why)) return 0;
                    notice=TemporaryFolder.With(notice,why);
                    args=new string[0];
                }
                // Asked before anything can write the profile: no profile yet is a first launch (tour).
                // The installer writes one for the graphics card it found, so a logs folder counts
                // too: the first start of the game makes it.
                bool firstRun=FirstRun(install,p); notice=TemporaryFolder.With(notice,temporary);
                // A newer public release is offered before the window opens (AutoUpdate).
                if(args.Length==0 && !opened && stopped==null && AutoUpdate.AtStart(install,p)) return 0;
                FullState full=null; SetupTools tools=null;
                if(!(args.Length>=2 && args[0]=="--preview")) {
                    // What is missing is said in the classic window's bar, which can set it up; nothing
                    // stands in the way of the start. A start that failed is tried again at the next one.
                    tools=new SetupTools { Log=line=>FullSetup.Log(install,p,line) };
                    full=stopped ?? FullSetup.Look(tools,UiState.Load(install).OwnWebFolder,install.Temp(p));
                    // One that died while opening left no word: the classic window, this once. Not when the
                    // player has just pressed "Try the full launcher again".
                    if(FullSetup.Died(install.Temp(p)) && !opened && full.Fine) full.Stop("the last start ended before its page opened, without an error");
                    if(full.Fine && !args.Contains("--legacy-ui")) {
                        int code=WebHost.Run(install,p,notice,firstRun,full);
                        if(full.Fine) return code;
                        try { tools.OpenLauncher(FullSetup.ClassicArguments(full.Why)); return 0; }
                        catch(Exception e) when(e is System.ComponentModel.Win32Exception || e is InvalidOperationException) { }   // then here
                    }
                    if(!full.Fine) tools.Log("classic window instead of the full launcher: "+full.Kind+". "+full.Why);
                }
                int crashZoom; if(args.Length==3 && args[0]=="--preview" && args[2].StartsWith("CrashReport") && Int32.TryParse(args[2].Substring(11),out crashZoom)) { Theme.Zoom=crashZoom/100f; CrashWindow.Preview(args[1]); return 0; }
                if(args.Length==3 && args[0]=="--preview" && args[2]=="PreReleaseOffer") { AutoUpdate.PreviewOffer(args[1]); return 0; }
                using(var launcher=new Launcher(install,p,notice)) {
                    if(args.Length>=2 && args[0]=="--preview") {
                        if(args.Length>=4 && args[3]=="compact") launcher.Size=launcher.MinimumSize;
                        // [state of the bar] [scaling in percent], for its pictures.
                        if(args.Length>=5) launcher.ShowFallbackView(args[4]);
                        if(args.Length>=6) launcher.PreviewScale=Int32.Parse(args[5]);
                        launcher.Preview(args[1],args.Length>=3?args[2]:"Play");
                    }
                    else {
                        launcher.ShowFallback(full,tools);
                        launcher.Shown+=(s,e)=>launcher.WebOpened();
                        launcher.ClassicNews(UiState.Load(install),firstRun);
                        Application.Run(launcher);
                    }
                }
                return 0;
            } catch(Exception error) {
                if(ErrorToFile(args))
                    File.WriteAllText(args[1]+".error.txt",error.ToString());
                else MessageBox.Show(error.Message,"Liveleek",MessageBoxButtons.OK,MessageBoxIcon.Error);
                return 1;
            }
        }
        /// The test commands name a file for their report, and an error goes beside it. --play is a player's start.
        internal static bool ErrorToFile(string[] args) { return args.Length>=2 && args[0].StartsWith("--") && args[0]!="--play"; }
        /// Headless launch for `Liveleek.exe --play` (invoked by VISE Manager's PLAY.cmd).
        /// Returns true if the game (or handoff companion) was launched or is already running;
        /// false when it cannot start, so that the caller opens the Liveleek window. `why` is said there.
        internal static bool QuickPlay(Install install,Profile p,bool direct,out string why) {
            why=null;
            if(Install.RuntimeProcesses.Any(SaveSearch.ProcessNames().Contains))
                foreach(string name in Install.RuntimeProcesses)
                foreach(Process existing in Process.GetProcessesByName(name)) {
                    using(existing) { if(!existing.HasExited) return true; }
                }
            var startedBefore=new List<Process>();
            try {
                Launcher.RefuseBrokenSaves(install,p);
                var store=new ModStore(install.Root);
                ModProfile active=null;
                if(p.ModsEnabled && !String.IsNullOrEmpty(p.ModProfile)) {
                    active=store.Profiles().FirstOrDefault(x=>x.Id==p.ModProfile);
                    if(active!=null) {
                        if(store.WrongVise(active)) return false; // the window gets the right one (ModManager.Mend)
                        try { store.Sync(active); }
                        catch(Exception e) { why="The mod profile "+active.Name+" could not be prepared. "+e.Message; return false; }
                        ViseBridge.Sync(install,p,store);
                        string uname=Launcher.UsableName(p);
                        if(p.NameInMods && uname!=null) store.WriteNames(active,uname);
                        var plan=store.Make(active);
                        var handoff=direct ? null : plan.Companions.FirstOrDefault(x=>x.Mode=="handoff");
                        if(handoff!=null) { Launcher.StartCompanion(install,p,active,store,handoff,false)?.Dispose(); return true; }
                        foreach(var comp in plan.Companions.Where(x=>x.Mode=="before")) {
                            var proc=Launcher.StartCompanion(install,p,active,store,comp,true);
                            if(proc!=null && comp.CloseWithGame) startedBefore.Add(proc);
                            else proc?.Dispose();
                        }
                        if(plan.Companions.Any(x=>x.Mode=="before")) System.Threading.Thread.Sleep(1200);
                    }
                }
                var start=install.StartInfo(p);
                if(active!=null) store.Began(active);
                string logPath=Path.Combine(install.Logs(p),"liveleek-"+DateTime.Now.ToString("yyyyMMdd-HHmmss-fff")+".log");
                using(var writer=new StreamWriter(new FileStream(logPath,FileMode.CreateNew,FileAccess.Write,FileShare.ReadWrite),new System.Text.UTF8Encoding(false),32*1024))
                using(var proc=new Process { StartInfo=start }) {
                    var gate=new object();
                    proc.OutputDataReceived+=(s,e)=>{ if(e.Data!=null) lock(gate) try { writer.WriteLine(e.Data); } catch(IOException) { } };
                    proc.ErrorDataReceived+=(s,e)=>{ if(e.Data!=null) lock(gate) try { writer.WriteLine(e.Data); } catch(IOException) { } };
                    proc.Start();
                    proc.BeginOutputReadLine(); proc.BeginErrorReadLine();
                    proc.WaitForExit();
                }
                return true;
            } catch(Exception e) when(!(e is OutOfMemoryException)) {
                // Blocked by virus protection, or it asks for administrator rights: the window says so.
                why="The game could not be started. "+e.Message; return false;
            } finally { Launcher.CloseCompanions(startedBefore); }
        }
        // The launcher's window is Microsoft Edge WebView2 (Photino); .NET is bundled and the
        // runtime's VC++ DLLs ship in bin/, so WebView2 is the one thing a PC may lack (the
        // installer offers it). Its Evergreen runtime registers its version under EdgeUpdate's
        // client key (machine-wide, or per user); FallbackSetup.cs asks WebView2's loader as well.
        // Missing or broken, the classic window opens with a bar that sets it up (FallbackBar.cs).
        const string WebView2Client=@"Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
        internal static bool FirstRun(Install install,Profile p) {
            if(!File.Exists(install.Saved) && !install.HasBackup) return true;
            try { return !Directory.Exists(install.Logs(p)); } catch(ArgumentException) { return false; } catch(NotSupportedException) { return false; } catch(IOException) { return false; }
        }
        internal static bool WebView2Installed() {
            foreach(var key in new[] {
                @"HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\"+WebView2Client,
                @"HKEY_LOCAL_MACHINE\SOFTWARE\"+WebView2Client,
                @"HKEY_CURRENT_USER\Software\"+WebView2Client }) {
                try {
                    if(WebView2Version(Microsoft.Win32.Registry.GetValue(key,"pv",null) as string)) return true;
                } catch(System.Security.SecurityException) { } catch(IOException) { } catch(UnauthorizedAccessException) { }
            }
            return false;
        }
        internal static bool WebView2Version(string pv) {
            return !String.IsNullOrWhiteSpace(pv) && pv.Trim()!="0.0.0.0";
        }
        static void TestAutoUpdate() {
            Action<bool,string> check=(ok,what)=>{ if(!ok) throw new InvalidOperationException("Auto-update check: "+what); };
            check(AutoUpdate.Newer("1.3.15.kangaroo","1.3.14.kangaroo"),"newer patch");
            check(AutoUpdate.Newer("1.4.0.wombat","1.3.14.kangaroo"),"newer minor");
            check(AutoUpdate.Newer("1.3.19.wallaby","1.3.18.kangaroo"),"newer patch, new suffix");
            check(!AutoUpdate.Newer("1.3.18.kangaroo","1.3.19.wallaby"),"older patch, old suffix");
            check(AutoUpdate.Newer("v1.3.14.1","1.3.14.kangaroo"),"longer version");
            check(!AutoUpdate.Newer("1.3.14.kangaroo","1.3.14.kangaroo"),"same version");
            check(!AutoUpdate.Newer("1.3.12.kangaroo","1.3.14.kangaroo"),"older version");
            check(!AutoUpdate.Newer("release","1.3.14.kangaroo"),"unnumbered tag");
            string hash=new string('a',64);
            string sample="{\"tag_name\":\"1.3.15.kangaroo\",\"draft\":false,\"html_url\":\"https://github.com/"+AutoUpdate.Repository+"/releases/tag/1.3.15.kangaroo\",\"body\":\"notes\",\"assets\":["+
                "{\"name\":\"Liveleek-Windows-x64-1.3.15.kangaroo-FULL.zip\",\"size\":9,\"digest\":\"sha256:"+new string('b',64)+"\",\"browser_download_url\":\"https://github.com/"+AutoUpdate.Repository+"/releases/download/1.3.15.kangaroo/Liveleek-Windows-x64-1.3.15.kangaroo-FULL.zip\"},"+
                "{\"name\":\"Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip\",\"size\":52428800,\"digest\":\"sha256:"+hash+"\",\"browser_download_url\":\"https://github.com/"+AutoUpdate.Repository+"/releases/download/1.3.15.kangaroo/Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip\"},"+
                "{\"name\":\"Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip.sha256\",\"size\":100,\"digest\":null,\"browser_download_url\":\"https://github.com/"+AutoUpdate.Repository+"/releases/download/1.3.15.kangaroo/Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip.sha256\"}]}";
            var release=AutoUpdate.Parse(sample);
            check(release!=null && release.Version=="1.3.15.kangaroo" && release.Digest==hash && release.Size==52428800 &&
                release.ZipName.EndsWith("-UPDATE.zip") && release.ShaUrl.EndsWith(".sha256"),"release parse");
            check(AutoUpdate.Parse(sample.Replace("https://github.com/"+AutoUpdate.Repository+"/releases/download/1.3.15.kangaroo/Liveleek-Windows-x64-1.3.15.kangaroo-UPDATE.zip\"","https://example.com/x.zip\""))==null,"foreign download host refused");
            check(AutoUpdate.Parse(sample.Replace("sha256:"+hash,"md5:00"))==null,"missing digest refused");
            check(AutoUpdate.ShaFile(hash.ToUpperInvariant()+"  Liveleek-UPDATE.zip\r\n")==hash,"sha256 file");
            check(AutoUpdate.ShaFile("nothing here")==null,"sha256 file without a hash");
            check(new Profile().CheckUpdates,"updates checked by default");
        }
        // 1.3.57: after an update only the newest rollback folders stay, and nothing with another name is touched.
        static void TestPruneBackups(string scratch) {
            string root=Path.Combine(scratch,"prune-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(root);
            try {
                var made=new List<string>();
                for(int i=0;i<6;i++) {
                    string folder=Path.Combine(root,"liveleek-update-backup-"+Guid.NewGuid().ToString("N"));
                    Directory.CreateDirectory(Path.Combine(folder,"bin"));
                    File.WriteAllText(Path.Combine(folder,"bin","larp.exe"),"inert rollback file");
                    Directory.SetCreationTimeUtc(folder,new DateTime(2026,12,1+i,0,0,0,DateTimeKind.Utc));
                    made.Add(folder);
                }
                // The update's own folder is the oldest by its date here: it is kept all the same.
                string newest=made[0];
                string other=Path.Combine(root,"liveleek-update-backup-notes"), plain=Path.Combine(root,"logs");
                Directory.CreateDirectory(other); Directory.CreateDirectory(plain);
                if(PackageUpdate.IsBackupName("liveleek-update-backup-notes") || PackageUpdate.IsBackupName("liveleek-update-backup-"+new string('A',32)) ||
                    !PackageUpdate.IsBackupName(Path.GetFileName(newest)))
                    throw new Exception("Rollback folder names are not told apart.");
                int removed=PackageUpdate.PruneBackups(root,newest);
                var left=made.Where(Directory.Exists).ToList();
                if(removed!=3 || left.Count!=PackageUpdate.KeptBackups || !left.Contains(newest) || !left.Contains(made[5]) || !left.Contains(made[4]) ||
                    !Directory.Exists(other) || !Directory.Exists(plain))
                    throw new Exception("Old rollback folders are not pruned to the newest "+PackageUpdate.KeptBackups+".");
                if(PackageUpdate.PruneBackups(root,newest)!=0) throw new Exception("Rollback folders are pruned twice.");
            } finally { Directory.Delete(root,true); }
        }
        static void Test(Install packaged,string report) {
            Launcher.TestControllerNavigation();
            if(!WebView2Version("131.0.2903.70") || WebView2Version("0.0.0.0") || WebView2Version(" ") || WebView2Version(null))
                throw new InvalidOperationException("WebView2 runtime version check");
            TestAutoUpdate();
            string fallback=FallbackTests.Logic(Path.GetDirectoryName(Path.GetFullPath(report)));
            TestPruneBackups(Path.GetDirectoryName(Path.GetFullPath(report)));
            CrashTests.Texts(Path.GetDirectoryName(Path.GetFullPath(report)));
            PreReleaseTests.Rules();
            string root=Path.Combine(Path.GetDirectoryName(Path.GetFullPath(report)),"smoke-"+Guid.NewGuid().ToString("N"));
            var install=new Install(root);
            Directory.CreateDirectory(install.Shaders);
            File.WriteAllText(install.Runtime,"inert test file");
            File.WriteAllText(Path.Combine(install.Shaders,"test.dxil"),"inert test shader");
            var defaults = new Profile();
            if(defaults.Upscaler!="off" || defaults.FrameGen!="off" || defaults.RayReconstruction ||
                defaults.Advanced.ContainsKey("LARP_TEX_COMPACT") || defaults.Advanced.ContainsKey("LARP_FG_BACKEND"))
                throw new Exception("The fresh profile enables optional GPU features.");
            // 1.3.44: lowering texture detail when VRAM is full is on for a fresh profile.
            if(!defaults.TexturePressure) throw new Exception("Texture pressure is not on by default.");
            // 1.3.45: Diagnostic mode (DRED and the hitch log) is off for a fresh profile.
            if(defaults.DiagnosticMode) throw new Exception("Diagnostic mode is on by default.");
            // 1.3.51: the small VRAM margin is off for a fresh profile.
            if(defaults.SmallVramMargin) throw new Exception("The small VRAM margin is on by default.");
            // The runtime build for this CPU: bin/larp.exe unless the CPU lacks its instructions
            // and bin/larp-compat.exe is there.
            if(!String.Equals(Install.RuntimeFor(install.Bin,false),Path.Combine(install.Bin,"larp.exe"),StringComparison.OrdinalIgnoreCase))
                throw new Exception("Without larp-compat.exe the runtime is not bin/larp.exe.");
            File.WriteAllText(Path.Combine(install.Bin,Install.CompatRuntimeName),"inert test file");
            if(!String.Equals(Install.RuntimeFor(install.Bin,false),Path.Combine(install.Bin,Install.CompatRuntimeName),StringComparison.OrdinalIgnoreCase) ||
                !String.Equals(Install.RuntimeFor(install.Bin,true),Path.Combine(install.Bin,"larp.exe"),StringComparison.OrdinalIgnoreCase))
                throw new Exception("The runtime build is not chosen by the CPU.");
            // 1.3.54.1: it ships in assets/runtime/, which every older updater takes, and goes to bin/
            // only on such a CPU, over another version's.
            string shipped=Path.Combine(root,Install.CompatPayload.Replace('/',Path.DirectorySeparatorChar)), placed=Path.Combine(install.Bin,Install.CompatRuntimeName);
            Directory.CreateDirectory(Path.GetDirectoryName(shipped)); File.WriteAllText(shipped,"inert new version");
            if(Install.PlaceCompatRuntime(root,true) || File.ReadAllText(placed)!="inert test file") throw new Exception("The compat runtime is replaced on a CPU that does not run it.");
            if(!Install.PlaceCompatRuntime(root,false) || File.ReadAllText(placed)!="inert new version") throw new Exception("The shipped compat runtime is not put in bin/.");
            if(Install.PlaceCompatRuntime(root,false)) throw new Exception("The compat runtime is copied again when it is the same.");
            File.Delete(placed);
            if(!Install.CpuRunsOptimized()) throw new Exception("This PC's CPU is not counted as x86-64-v3 (the build PC has one).");
            var p=new Profile { Game="Game Folder", Upscaler="off", FrameGen="off", Console="series-s", RayTracing=false, Refresh="180", DlssPreset="M" };
            string exe=install.GameExe(p);
            Directory.CreateDirectory(Path.GetDirectoryName(exe));
            File.WriteAllText(exe,"inert test title");
            if(install.Check(p)!=null) throw new Exception(install.Check(p));
            // 1.3.58: the tour's memory, the Settings switches, save reading, the search and the copy.
            OverhaulTests.Run(install,p,Path.GetDirectoryName(Path.GetFullPath(report)));
            AdviceTests.Rules();
            var start=install.StartInfo(p);
            if(!start.Arguments.Contains("--console series-s") || !start.Arguments.Contains("\""+exe+"\"") ||
                start.EnvironmentVariables["LARP_NO_RT"]!="1" || start.EnvironmentVariables["LARP_UPSCALER_SCALE"]!="0.5" || start.EnvironmentVariables.ContainsKey("LARP_HOST_FRAME_RATE") ||
                start.EnvironmentVariables["LARP_PIPELINE_CACHE_DIR"]!=Path.Combine(root,"cache","pipelines") ||
                start.EnvironmentVariables["TEMP"]!=Path.Combine(root,"temp") ||
                start.EnvironmentVariables["LARP_WARM"]!="used" || start.EnvironmentVariables["LARP_KEPT_ORDER"]!="0" ||
                start.EnvironmentVariables["LARP_TEXTURE_PRESSURE"]!="on" || start.EnvironmentVariables["LARP_DLSS_PRESET"]!="M") throw new Exception("Launch arguments or child environment do not match the profile.");
            if(start.EnvironmentVariables["LARP_RAY_RECONSTRUCTION"]!="0") throw new Exception("Ray Reconstruction is not off by default.");
            if(start.EnvironmentVariables.ContainsKey("LARP_D3D12_DRED") || start.EnvironmentVariables.ContainsKey("LARP_HITCH_LOG"))
                throw new Exception("Diagnostic switches reach the runtime with Diagnostic mode off.");
            if(start.EnvironmentVariables.ContainsKey("LARP_VRAM_MARGIN_MB")) throw new Exception("A VRAM margin reaches the runtime with the switch off.");
            p.SmallVramMargin=true; p.Advanced["LARP_VRAM_MARGIN_MB"]="2048";
            if(install.StartInfo(p).EnvironmentVariables["LARP_VRAM_MARGIN_MB"]!=Install.VramMargin()) throw new Exception("The small VRAM margin did not reach the runtime.");
            p.SmallVramMargin=false;
            if(install.StartInfo(p).EnvironmentVariables["LARP_VRAM_MARGIN_MB"]!="2048") throw new Exception("The Advanced VRAM margin did not reach the runtime.");
            p.Advanced.Remove("LARP_VRAM_MARGIN_MB");
            p.DiagnosticMode=true;
            start=install.StartInfo(p);
            if(start.EnvironmentVariables["LARP_D3D12_DRED"]!="1" || start.EnvironmentVariables["LARP_HITCH_LOG"]!="1")
                throw new Exception("Diagnostic mode did not reach the runtime.");
            p.DiagnosticMode=false;
            p.TexturePressure=false; p.DlssPreset="K"; p.RayReconstruction=true;
            start=install.StartInfo(p);
            if(start.EnvironmentVariables["LARP_TEXTURE_PRESSURE"]!="off" || start.EnvironmentVariables["LARP_DLSS_PRESET"]!="K" || start.EnvironmentVariables["LARP_RAY_RECONSTRUCTION"]!="1")
                throw new Exception("Texture pressure, DLSS preset or Ray Reconstruction did not reach the runtime.");
            p.RayTracing=true; p.Console="series-x"; p.CardBudget="10640";
            p.Warmup="Full warmup"; p.MipEviction="Title-guided";
            start=install.StartInfo(p);
            if(start.EnvironmentVariables["LARP_WARM"]!="0" || start.EnvironmentVariables["LARP_KEPT_ORDER"]!="1")
                throw new Exception("Performance controls did not reach the runtime.");
            if(start.EnvironmentVariables["LARP_NO_RT"]!="0" || !start.Arguments.Contains("--card-budget 10640"))
                throw new Exception("RT on or manual card budget did not reach the runtime command.");
            p.MipEviction="Title-guided + report";
            if(install.StartInfo(p).EnvironmentVariables["LARP_KEPT_ORDER"]!="1+report")
                throw new Exception("Combined title-guided eviction and reporting did not reach the runtime.");
            p.MipEviction="Least recently used";
            if(install.StartInfo(p).EnvironmentVariables["LARP_KEPT_ORDER"]!="0")
                throw new Exception("Least-recently-kept eviction did not reach the runtime.");
            p.MipEviction="Report only";
            if(install.StartInfo(p).EnvironmentVariables["LARP_KEPT_ORDER"]!="report")
                throw new Exception("Least-recently-kept eviction plus reporting did not reach the runtime.");
            install.Save(p);
            if(!install.Read().RayTracing || install.Read().Refresh!="180") throw new Exception("Profile did not round-trip.");
            p.Refresh="240"; install.Save(p);
            if(!install.HasBackup || install.ReadBackup().Refresh!="180" || install.Read().Refresh!="240")
                throw new Exception("Previous profile was not kept during save.");
            var older=new Profile { DefaultsAdded=69 }; older.Advanced["LARP_DEFER_LISTS"]="1"; older.Advanced["LARP_INFLATE"]="old";
            install.Save(older); older=install.Read();
            if(older.Advanced.ContainsKey("LARP_DEFER_LISTS") || older.Advanced["LARP_INFLATE"]!="old" || older.DefaultsAdded!=Profile.CleanedSet)
                throw new Exception("A saved LARP_DEFER_LISTS was not turned off, or something else changed.");
            older.Advanced["LARP_DEFER_LISTS"]="1"; install.Save(older);
            if(install.Read().Advanced["LARP_DEFER_LISTS"]!="1") throw new Exception("LARP_DEFER_LISTS set again after the update did not stay.");
            install.Save(p);
            Field setting=install.GameFields.First();
            string ini=install.SettingsFile(p);
            Install.Write(ini,"[unrelated]\nkeep=this\n");
            Install.UpdateIni(ini,new Dictionary<Field,string>{{setting,setting.Choices.First()}});
            if(Install.ReadIni(ini)["keep"]!="this" || Install.ReadIni(ini)[setting.Key]!=setting.Choices.First())
                throw new Exception("INI update lost an existing setting.");
            if(packaged.EnvFields.Count<30 || packaged.GameFields.Count<15) throw new Exception("Incomplete settings catalog.");
            string classic=ClassicTests.Run(Path.GetDirectoryName(Path.GetFullPath(report)));
            string features=FeatureTests.Run(packaged,Path.GetDirectoryName(Path.GetFullPath(report)));
            Directory.Delete(root,true);
            File.WriteAllText(report,"PASS: controller stick mapping, profile round-trip, Series X/S, RT, frame pacing, budgets, warmup, mip eviction, portable paths and INI preservation."+Environment.NewLine+
                "PASS (1.3.58): tour and window memory, "+Quick.All.Length+" Settings switches to their runtime variables, player name, save header reading, search for other builds' saves, copy with every step broken, held open and cut short, backups put back, window placement."+Environment.NewLine+features+Environment.NewLine+
                fallback+Environment.NewLine+
                classic+Environment.NewLine+
                "PASS (1.3.58, crash report): "+CrashTests.Said+Environment.NewLine+
                "PASS (1.3.58, advice): what held a run back, each suggestion on the PCs it is for, conflicts, last steps, damaged and stopped runs, 38,016 made-up PCs and runs, before and after; settings edited by hand, damaged, held, or changed by another window."+Environment.NewLine+
                PreReleaseTests.Said+Environment.NewLine+
                packaged.GameFields.Count+" game settings. "+packaged.EnvFields.Count+" runtime environment keys.");
        }
    }
}
