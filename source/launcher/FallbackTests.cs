using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Net.Sockets;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace Liveleek {
    /// The classic window's bar and the setup behind it. Everything about WebView2 is a made-up
    /// answer: no test asks for the internet, runs Microsoft's installer or changes this PC.
    internal static class FallbackTests {
        static void Require(bool ok,string what) { if(!ok) throw new InvalidOperationException("Fallback setup: "+what); }

        sealed class Answers : HttpMessageHandler {
            readonly Func<HttpRequestMessage,CancellationToken,Task<HttpResponseMessage>> answer; internal readonly List<string> Asked=new List<string>();
            internal Answers(Func<HttpRequestMessage,CancellationToken,Task<HttpResponseMessage>> answer) { this.answer=answer; }
            protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request,CancellationToken stop) { Asked.Add(request.RequestUri.ToString()); return answer(request,stop); }
        }
        static HttpResponseMessage Sends(byte[] body) { return new HttpResponseMessage(HttpStatusCode.OK) { Content=new ByteArrayContent(body) }; }
        static HttpResponseMessage Leads(string to) { var r=new HttpResponseMessage(HttpStatusCode.Moved); r.Headers.Location=new Uri(to,UriKind.RelativeOrAbsolute); return r; }
        const string Host="https://msedge.sf.dl.delivery.mp.microsoft.com/setup.exe";

        /// A PC of the test's own. What it is asked to run is one of Windows' own small programs, which
        /// ends with the code the test wants.
        sealed class Pc {
            internal bool Registered, Loader, Signed=true, InstallWorks=true; internal int Code, LoaderCode=unchecked((int)0x80070002), Started, Opened, Pages; internal string Ran, With, Arguments; internal readonly HashSet<string> Programs=new HashSet<string>();
            internal Func<HttpRequestMessage,CancellationToken,Task<HttpResponseMessage>> Net; internal Answers Last; internal readonly SetupTools Tools; internal readonly List<string> Said=new List<string>(); internal string Command; internal Exception StartFails;
            internal readonly byte[] Body=new byte[300000];
            internal Pc(string scratch) {
                Net=(q,s)=>Task.FromResult(q.RequestUri.Host=="go.microsoft.com" ? Leads(Host) : Sends(Body));
                Tools=new SetupTools {
                    Registered=()=>Registered, Loader=()=>Loader ? (0,"143.0.1.2") : (LoaderCode,null), Files=()=>null, Writable=_=>true, TempRoot=scratch, Other=()=>null, Elevated=()=>false,
                    Handler=()=>Last=new Answers((q,s)=>Net(q,s)), Refused=_=>Signed ? null : "it has no signature",
                    Start=(file,arguments)=> {
                        Started++; Ran=file; With=arguments; Require(File.Exists(file),"the setup was started before it was there");
                        bool replaced=true; try { File.WriteAllText(file,"another program"); } catch(IOException) { replaced=false; }
                        Require(!replaced,"the checked setup could be replaced before it ran");
                        if(StartFails!=null) throw StartFails;
                        if(InstallWorks) Registered=Loader=true;
                        return Process.Start(new ProcessStartInfo("cmd.exe",Command ?? "/c exit "+Code) { UseShellExecute=false, CreateNoWindow=true });
                    },
                    OpenPage=_=>Pages++, OpenLauncher=a=>{ Opened++; Arguments=a; }, Runs=Programs.Contains, Log=Said.Add, LookLimit=TimeSpan.FromMilliseconds(50)
                };
            }
        }
        static SetupResult Do(Pc pc,CancellationTokenSource stop=null,Action<int,string> progress=null,FullSetup setup=null) {
            return Task.Run(()=>(setup ?? new FullSetup(pc.Tools)).Run(progress ?? ((v,l)=>{ }),stop?.Token ?? CancellationToken.None)).GetAwaiter().GetResult();
        }

        /// `--fallback-test <report>`: these tests by themselves. They are part of the two usual ones too.
        internal static void Alone(string report) {
            string root=Path.Combine(Path.GetDirectoryName(Path.GetFullPath(report)),"fallback-alone-"+Guid.NewGuid().ToString("N")); Directory.CreateDirectory(root);
            try { string logic=Logic(root); File.WriteAllLines(report,new[]{ logic, Window(root) }); } finally { Directory.Delete(root,true); }
        }

        internal static string Logic(string scratch) {
            string root=Path.Combine(scratch,"fallback-"+Guid.NewGuid().ToString("N")); Directory.CreateDirectory(root);
            try {
                Pc pc=new Pc(root);
                FullState Look()=>FullSetup.Look(pc.Tools,false,null);
                Require(Look().Kind==FullKind.Missing,"a PC without WebView2");
                pc.Registered=true; Require(Look().Kind==FullKind.Broken,"registered but not found by its loader");
                pc.Loader=true; var fine=Look(); Require(fine.Fine && fine.Folder==null,"a PC with WebView2");
                pc.Registered=false; Require(Look().Fine,"found by the loader only: Photino opens with it");
                Require(FullSetup.Look(pc.Tools,true,null).Folder==FullSetup.OwnFolder,"the folder of its own");
                pc.Tools.Writable=f=>f!=FullSetup.SharedFolder; Require(Look().Folder==FullSetup.OwnFolder,"another folder when the first cannot be written");
                pc.Tools.Writable=_=>false; Require(Look().Kind==FullKind.Folder,"no folder at all"); pc.Tools.Writable=_=>true;
                pc.Tools.Files=()=>"gone"; Require(Look().Kind==FullKind.Files,"a native file that does not load"); pc.Tools.Files=()=>null;
                pc.Tools.Loader=()=>throw new DllNotFoundException("gone"); Require(Look().Kind==FullKind.Files,"the loader's file missing");
                foreach(var odd in new Exception[]{ new FileLoadException("x"), new System.Runtime.InteropServices.SEHException("x"), new System.Security.SecurityException("x") }) { pc.Tools.Loader=()=>throw odd; Require(Look().Kind==FullKind.Files,odd.GetType().Name+" from the loader"); }
                string blocked=Path.Combine(root,"a-file"); File.WriteAllText(blocked,""); Require(!FullSetup.CanWrite(blocked) && FullSetup.CanWrite(Path.Combine(root,"new","folder")),"looking whether a folder can be written");

                foreach(string good in new[]{ FullSetup.Link,Host,"https://microsoft.com/x" }) Require(FullSetup.Trusted(new Uri(good)),"refused "+good);
                foreach(string bad in new[]{ "http://go.microsoft.com/x","https://microsoft.com.example.org/x","https://notmicrosoft.com/x","https://go.microsoft.com:8443/x","https://a@go.microsoft.com/x","https://example.org/microsoft.com","file:///c:/x.exe" }) Require(!FullSetup.Trusted(new Uri(bad)),"trusted "+bad);

                // Everything goes well.
                pc=new Pc(root); int most=0; var lines=new HashSet<string>(); var end=Do(pc,null,(v,l)=>{ most=Math.Max(most,v); lines.Add(l); });
                Require(end.End==SetupEnd.Ready && end.Text=="" && pc.With=="/silent /install" && pc.Started==1 && most==100 && lines.Count>=4 && pc.Last.Asked.SequenceEqual(new[]{ FullSetup.Link,Host }),"a setup that works: "+end.End+" "+end.Text);
                Require(!Directory.EnumerateDirectories(root,"Liveleek-WebView2-Setup-*").Any(),"the download stays behind");
                pc=new Pc(root) { Code=7 }; end=Do(pc); Require(end.End==SetupEnd.Ready && end.Text.Contains("0x00000007"),"a code other than 0 with WebView2 there");
                pc=new Pc(root) { InstallWorks=false, Loader=true }; Require(Look().Fine && Do(pc).End==SetupEnd.Ready,"found by the loader only: the setup judges as the start does");
                pc=new Pc(root) { InstallWorks=false, Registered=true, Code=unchecked((int)0x80040828) }; end=Do(pc); Require(end.End==SetupEnd.Failed && end.Ran,"a setup that did not repair");
                pc=new Pc(root) { Net=(q,s)=>throw new HttpRequestException("x") }; Require(!Do(pc).Ran,"a setup that never ran");
                // One that already runs, begun by an earlier launcher: waited for, its code read, no second one.
                using(var begun=Process.Start(new ProcessStartInfo("cmd.exe","/c ping -n 2 127.0.0.1 >nul & exit 7") { UseShellExecute=false, CreateNoWindow=true })) {
                    int number=begun.Id; pc=new Pc(root) { Loader=true }; pc.Tools.Other=()=>Process.GetProcessById(number); end=Do(pc);
                    Require(end.End==SetupEnd.Ready && begun.HasExited && end.Text.Contains("0x00000007") && pc.Started==0 && pc.Last==null,"a setup that already runs: "+end.End+" "+end.Text);
                }
                // What a closed launcher left is removed, but not what another may be loading just now.
                string stale=Path.Combine(root,"Liveleek-WebView2-Setup-old"), fresh=Path.Combine(root,"Liveleek-WebView2-Setup-new"); foreach(string f in new[]{ stale,fresh }) { Directory.CreateDirectory(f); File.WriteAllText(Path.Combine(f,"x.exe"),""); }
                Directory.SetCreationTimeUtc(stale,DateTime.UtcNow.AddHours(-1)); FullSetup.Tidy(root); Require(!Directory.Exists(stale) && Directory.Exists(fresh),"tidying old downloads"); Directory.Delete(fresh,true);
                // The folder used when Liveleek runs as administrator.
                string guarded=Path.Combine(root,"guarded"); FullSetup.AdminsOnly(guarded,false);
                bool put=true; try { File.WriteAllText(Path.Combine(guarded,"version.dll"),""); } catch(UnauthorizedAccessException) { put=false; }
                Require(put==Environment.IsPrivilegedProcess,"a program without administrator rights can put a file beside the setup");
                var open=new System.Security.AccessControl.DirectorySecurity(); open.SetAccessRuleProtection(false,false); new DirectoryInfo(guarded).SetAccessControl(open); Directory.Delete(guarded,true);
                // A full launcher that died while it opened.
                string temp=Path.Combine(root,"opening"); Require(!FullSetup.Died(temp),"no start before"); string mark=FullSetup.Opening(temp); Require(mark!=null && !FullSetup.Died(temp) && File.Exists(mark),"one that is still opening");
                FullSetup.Opened(mark); Require(!FullSetup.Died(temp) && !File.Exists(mark),"one that opened");
                using(var dead=Process.Start(new ProcessStartInfo("cmd.exe","/c exit 0") { UseShellExecute=false, CreateNoWindow=true })) {
                    string left=Path.Combine(temp,"launcher-opening-"+dead.Id+"-"+dead.StartTime.ToUniversalTime().Ticks); dead.WaitForExit(); File.WriteAllText(left,"");
                    using(new FileStream(left,FileMode.Open,FileAccess.Read,FileShare.Read)) Require(!FullSetup.Died(temp),"a mark that cannot be removed would keep the full launcher away");
                    Require(FullSetup.Died(temp) && !FullSetup.Died(temp),"one that died counts once");
                }

                void Fails(string what,string says,Action<Pc> make,bool started=false) {
                    var p=new Pc(root) { InstallWorks=false }; make(p); var r=Do(p);
                    Require(r.End==SetupEnd.Failed && r.Text.Contains(says) && (p.Started>0)==started,what+": "+r.End+" \""+r.Text+"\", started "+p.Started);
                    Require(!Directory.EnumerateDirectories(root,"Liveleek-WebView2-Setup-*").Any(),what+": the download stays behind");
                }
                Fails("offline","offline",p=>p.Net=(q,s)=>throw new HttpRequestException("no such host",new SocketException(11001)));
                Fails("a broken secure connection","secure connection",p=>p.Net=(q,s)=>throw new HttpRequestException("ssl",new System.Security.Authentication.AuthenticationException("bad")));
                Fails("a network that forbids it","does not allow",p=>p.Net=(q,s)=>Task.FromResult(new HttpResponseMessage(HttpStatusCode.Forbidden)));
                Fails("a server's error","HTTP 503",p=>p.Net=(q,s)=>Task.FromResult(new HttpResponseMessage(HttpStatusCode.ServiceUnavailable)));
                Fails("another host","example.org",p=>p.Net=(q,s)=>Task.FromResult(Leads("https://example.org/MicrosoftEdgeWebview2Setup.exe")));
                Fails("no https after a redirect","not Microsoft's",p=>p.Net=(q,s)=>Task.FromResult(Leads("http://go.microsoft.com/x")));
                Fails("a circle","circle",p=>p.Net=(q,s)=>Task.FromResult(Leads(FullSetup.Link)));
                Fails("a huge answer","much larger",p=>p.Net=(q,s)=>{ var r=Sends(new byte[1]); r.Content.Headers.ContentLength=FullSetup.SizeLimit+1; return Task.FromResult(r); });
                Fails("a huge answer that does not say so","much larger",p=>p.Net=(q,s)=>Task.FromResult(new HttpResponseMessage(HttpStatusCode.OK) { Content=new StreamContent(new Endless()) }));
                Fails("an empty answer","broke off",p=>p.Net=(q,s)=>Task.FromResult(Sends(new byte[0])));
                Fails("a server that never answers","in time",p=>{ p.Tools.DownloadLimit=TimeSpan.FromMilliseconds(150); p.Net=async (q,s)=>{ await Task.Delay(Timeout.Infinite,s); return null; }; });
                Fails("a wrong signature","not signed by Microsoft",p=>p.Signed=false);
                Fails("blocked by a rule","administrator",p=>p.StartFails=new System.ComponentModel.Win32Exception(1260),true);
                Fails("permission refused","the answer was no",p=>p.StartFails=new System.ComponentModel.Win32Exception(1223),true);
                Fails("stopped by the virus protection","virus protection",p=>p.StartFails=new System.ComponentModel.Win32Exception(225),true);
                Fails("an exit code","0x00000005",p=>p.Code=5,true);
                Fails("policy's exit code","does not allow WebView2",p=>p.Code=unchecked((int)0x80040812),true);
                Fails("a setup that did nothing","still cannot find",p=>p.Code=0,true);
                Fails("registered after it, but not to be started","still cannot find",p=>p.Registered=true,true);

                // Cancelled while loading; then while Microsoft's program runs, which goes on, and the next try waits for the same one.
                using(var stop=new CancellationTokenSource()) {
                    pc=new Pc(root); pc.Net=async (q,s)=>{ stop.CancelAfter(50); await Task.Delay(Timeout.Infinite,s); return null; };
                    end=Do(pc,stop); Require(end.End==SetupEnd.Cancelled && end.Text.Contains("Nothing was installed") && pc.Started==0,"cancelled while loading");
                }
                using(var stop=new CancellationTokenSource()) {
                    pc=new Pc(root) { Command="/c ping -n 3 127.0.0.1 >nul & exit 0" }; var setup=new FullSetup(pc.Tools);
                    end=Do(pc,stop,(v,l)=>{ if(setup.Installing) stop.CancelAfter(100); },setup); Require(end.End==SetupEnd.Cancelled && end.Text.Contains("no longer waits") && pc.Started==1,"stopped waiting: "+end.Text);
                    end=Do(pc,null,null,setup); Require(end.End==SetupEnd.Ready && pc.Started==1,"a second setup is started beside the first");
                }
                pc=new Pc(root) { Command="/c ping -n 3 127.0.0.1 >nul", InstallWorks=false }; pc.Tools.InstallLimit=TimeSpan.FromMilliseconds(200);
                end=Do(pc); Require(end.End==SetupEnd.Failed && end.Text.Contains("longer than"),"the time limit");
                var tidy=Stopwatch.StartNew(); while(Directory.EnumerateDirectories(root,"Liveleek-WebView2-Setup-*").Any() && tidy.ElapsedMilliseconds<8000) Thread.Sleep(50);
                Require(!Directory.EnumerateDirectories(root,"Liveleek-WebView2-Setup-*").Any(),"the download of a setup nobody waited for stays behind");

                string signatures=Signatures(root);

                // The new launcher waits for the old one.
                using(var old=Process.Start(new ProcessStartInfo("cmd.exe","/c ping -n 2 127.0.0.1 >nul") { UseShellExecute=false, CreateNoWindow=true })) {
                    string id=old.Id.ToString(), ticks=old.StartTime.ToUniversalTime().Ticks.ToString();
                    Require(!FullSetup.OldGone(id,ticks,TimeSpan.FromMilliseconds(50)) && FullSetup.OldGone(id,"1",TimeSpan.Zero) && FullSetup.OldGone(id,ticks,TimeSpan.FromSeconds(20)) && old.HasExited,"waiting for the old launcher");
                }
                // Handing over to the classic window after a start that failed.
                using(var old=Process.Start(new ProcessStartInfo("cmd.exe","/c exit 0") { UseShellExecute=false, CreateNoWindow=true })) {
                    long ticks=old.StartTime.ToUniversalTime().Ticks; old.WaitForExit(); var said=FullSetup.ClassicArguments("the page \"x\" did not answer").Split(' '); Require(said[1]==Environment.ProcessId.ToString(),"the hand-over names this process"); said[1]=old.Id.ToString(); said[2]=ticks.ToString();
                    var after=FullSetup.ClassicAfter(said); Require(after.Kind==FullKind.Stopped && after.Why=="the page \"x\" did not answer" && FullSetup.ClassicAfter(new[]{ "--legacy-ui" })==null && FullSetup.ClassicAfter(new string[0])==null,"the hand-over to the classic window");
                }
                // The log makes no logs folder: that would tell the next start that it is not the first.
                var install=new Install(Path.Combine(root,"install")); Directory.CreateDirectory(install.Root); var profile=new Profile();
                FullSetup.Log(install,profile,"a line"); Require(!Directory.Exists(install.Logs(profile)) && File.Exists(Path.Combine(install.Temp(profile),"launcher-window.log")) && Program.FirstRun(install,profile),"the log before a first start");
                Directory.CreateDirectory(install.Logs(profile)); FullSetup.Log(install,profile,"a line"); Require(File.Exists(Path.Combine(install.Logs(profile),"launcher-window.log")),"the log");
                return "PASS (1.3.58, fallback setup): missing, broken, no folder, native files; https and Microsoft hosts only, size, time, offline, refusals, exit codes, cancel, one setup at a time, old downloads, a start that died; "+signatures;
            } finally { Directory.Delete(root,true); }
        }
        sealed class Endless : Stream {
            public override int Read(byte[] buffer,int offset,int count) { return count; }
            public override bool CanRead => true; public override bool CanSeek => false; public override bool CanWrite => false; public override long Length => throw new NotSupportedException();
            public override long Position { get => throw new NotSupportedException(); set => throw new NotSupportedException(); }
            public override void Flush() { } public override long Seek(long a,SeekOrigin b) { throw new NotSupportedException(); } public override void SetLength(long a) { } public override void Write(byte[] a,int b,int c) { }
        }

        /// The real check on real programs, none of which is run.
        static string Signatures(string root) {
            var told=new List<string>();
            string none=MicrosoftSignature.Refused(Environment.ProcessPath);
            if(!Environment.ProcessPath.EndsWith("dotnet.exe",StringComparison.OrdinalIgnoreCase)) { Require(none=="it has no signature","an unsigned program: "+(none ?? "accepted")); told.Add("unsigned refused"); }
            string text=Path.Combine(root,"MicrosoftEdgeWebview2Setup.exe"); File.WriteAllText(text,"<html>Sign in to this network</html>"); Require(MicrosoftSignature.Refused(text)!=null,"a page instead of a program");
            // Edge's own updater carries the same company's signature as the setup.
            string edge=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86),"Microsoft","EdgeUpdate","MicrosoftEdgeUpdate.exe");
            if(File.Exists(edge)) {
                string ours=MicrosoftSignature.Refused(edge); Require(ours==null,"Microsoft's own program is refused: "+ours); told.Add("Microsoft's accepted");
                var bytes=File.ReadAllBytes(edge); bytes[bytes.Length/2]^=1; string changed=Path.Combine(root,"changed.exe"); File.WriteAllBytes(changed,bytes);
                string why=MicrosoftSignature.Refused(changed); Require(why=="it was changed after it was signed","a changed program: "+(why ?? "accepted")); told.Add("changed after signing refused");
            }
            string other=new[]{ @"Git\cmd\git.exe",@"Git\git-bash.exe",@"NVIDIA Corporation\NVIDIA App\CEF\NVIDIA App.exe",@"Google\Chrome\Application\chrome.exe",@"Mozilla Firefox\firefox.exe",@"7-Zip\7z.exe",@"Unity Hub\Unity Hub.exe" }
                .Select(p=>Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),p)).FirstOrDefault(p=>File.Exists(p) && MicrosoftSignature.Refused(p)?.StartsWith("it is signed by")==true);
            told.Add(other!=null ? "another company's valid signature refused" : "NOT RUN: no program of another company here");
            return "signatures: "+String.Join(", ",told)+".";
        }

        static void Pump(Func<bool> until,string what) {
            var watch=Stopwatch.StartNew();
            while(!until()) { Require(watch.ElapsedMilliseconds<15000,what+" took too long"); Application.DoEvents(); Thread.Sleep(5); }
        }

        internal static string Window(string scratch) {
            string root=Path.Combine(scratch,"fallback-window"); Directory.CreateDirectory(root); var context=SynchronizationContext.Current; bool headless=DarkCombo.Headless; DarkCombo.Headless=false;
            // Without Application.Run, Windows Forms takes its context away after every DoEvents, and what
            // follows an await would run on another thread.
            bool auto=WindowsFormsSynchronizationContext.AutoInstall; WindowsFormsSynchronizationContext.AutoInstall=false; SynchronizationContext.SetSynchronizationContext(new WindowsFormsSynchronizationContext());
            try {
                int looked=0;
                foreach(int scale in new[]{ 0,96,144,192 }) foreach(bool small in new[]{ true,false }) {
                    using(var window=Make(root)) {
                        if(small) window.Size=window.MinimumSize;
                        window.Location=new Point(-20000,-20000); window.Show(); if(scale>0) window.ScaleForTest(scale); Application.DoEvents();
                        foreach(string view in Launcher.FallbackViews) {
                        window.NextView(view,scale); Application.DoEvents();
                        string at=view+(small ? ", smallest" : "")+" at "+(scale==0 ? window.DeviceDpi : scale)+" dpi";
                        foreach(string page in scale==0 ? new[]{ "Files","Play" } : new[]{ "Play" }) {
                            if(scale==0) { window.GoTo(page); Application.DoEvents(); }
                            var bar=window.Fallback; Require(bar.Visible && bar.Top==0 && bar.Bottom<=window.PageArea.Top,at+": the bar lies over the page");
                            var shown=bar.Controls.Cast<Control>().Where(c=>c.Visible).ToList();
                            foreach(var c in shown) {
                                Require(bar.ClientRectangle.Contains(c.Bounds),at+": \""+c.Text+"\" is cut off by the bar");
                                foreach(var d in shown) Require(c==d || !c.Bounds.IntersectsWith(d.Bounds),at+": \""+c.Text+"\" lies over \""+d.Text+"\"");
                                var need=TextRenderer.MeasureText(c.Text,c.Font,new Size(c.Width,Int32.MaxValue),c is Label ? TextFormatFlags.WordBreak|TextFormatFlags.NoPrefix : TextFormatFlags.NoPrefix);
                                Require(need.Width<=c.Width && need.Height<=c.Height,at+": \""+c.Text+"\" does not fit: "+need+" in "+c.Size);
                            }
                            if(page=="Play") { var play=window.PlayButton; Require(play.Visible && window.PageArea.RectangleToScreen(window.PageArea.ClientRectangle).Contains(play.RectangleToScreen(play.ClientRectangle)),at+": Play is not fully in view"); foreach(var c in All(window.PageArea).Where(c=>scale==0 && c is Label && c.Visible && c.Text.Length>0)) Require(c.Top+c.Font.Height<=c.Parent.ClientSize.Height,at+": \""+c.Text+"\" on Play is cut off"); }
                        }
                        // Tab reaches every button of the bar.
                        var reached=new HashSet<Control>(); Control from=null; for(int i=0;i<120;i++) { from=window.GetNextControl(from,true); if(from==null) break; if(from.TabStop && from.CanSelect) reached.Add(from); }
                        foreach(var b in window.Fallback.Controls.OfType<PillButton>().Where(b=>b.Visible)) Require(reached.Contains(b) && window.PadReaches(b),at+": the keyboard or the pad does not reach \""+b.Text+"\"");
                        looked++;
                        }
                        window.Close();
                    }
                }

                // Pressed for real, against made-up answers.
                (Launcher,Pc) Open(FullKind kind) { var pc=new Pc(root); var w=Make(root); w.ShowFallback(new FullState { Kind=kind },pc.Tools); w.Location=new Point(-20000,-20000); w.Show(); Application.DoEvents(); return (w,pc); }
                var (window2,p)=Open(FullKind.Missing);
                using(window2) {
                    var bar=window2.Fallback; Require(bar.First.Text==Launcher.SetUpFull,"the main button");
                    bar.First.Focus(); p.Net=(q,s)=>throw new HttpRequestException("offline",new SocketException(11001)); bar.First.PerformClick();
                    Pump(()=>bar.First.Text==Launcher.SetUpAgain,"offline"); Require(bar.Detail.Text.Contains("offline") && bar.Second.Text==Launcher.OpenDownload && p.Started==0 && window2.PlayButton.Visible,"offline");
                    Require(window2.ActiveControl!=null && bar.First.Focused || !window2.ContainsFocus,"the keyboard left the bar");
                    bar.Second.PerformClick(); Require(p.Pages==1,"Microsoft's page");
                    p.Net=async (q,s)=>{ await Task.Delay(Timeout.Infinite,s); return null; }; bar.First.PerformClick(); Pump(()=>bar.First.Text=="Cancel","loading");
                    Require(window2.FullRefused()!=null,"the full launcher can be opened during the setup"); window2.GoTo("Settings"); window2.GoTo("Play"); bar.First.PerformClick(); Pump(()=>bar.First.Text==Launcher.SetUpAgain,"cancel"); Require(bar.Title.Text.Contains("was not set up"),"cancel");
                    p.Net=new Pc(root).Net; bar.First.PerformClick(); Pump(()=>bar.First.Text==Launcher.OpenFull,"success"); Require(p.Opened==0,"it was opened without being asked");
                    foreach(string busy in new[]{ "larp","larp-compat","Liveleek.Update" }) { p.Programs.Add(busy); bar.First.PerformClick(); Require(p.Opened==0 && !window2.IsDisposed && window2.Visible && bar.First.Text==Launcher.OpenFull && bar.Detail.Text.Contains(busy=="Liveleek.Update" ? "update" : "Close the game"),"opened while "+busy+" runs: opened "+p.Opened+", open "+(window2.Visible && !window2.IsDisposed)+", \""+bar.First.Text+"\", can press "+bar.First.CanSelect+", "+bar.Detail.Text+" Log: "+String.Join(" / ",p.Said)); p.Programs.Clear(); }
                    var open=bar.First; open.PerformClick(); Require(p.Opened==1 && window2.IsDisposed && p.Arguments.StartsWith("--open-full "+Environment.ProcessId+" "),"opening the full launcher"); window2.FullOpen(); Require(p.Opened==1,"two launchers");
                }
                (window2,p)=Open(FullKind.Fine); using(window2) { Require(window2.Fallback.First.Text==Launcher.OpenFull && !window2.Fallback.Second.Visible,"the quiet bar"); p.Tools.OpenLauncher=_=>throw new InvalidOperationException("no"); window2.Fallback.First.PerformClick(); Require(window2.Visible && window2.Fallback.Title.Text.Contains("could not start"),"a launcher that does not start closed this window"); window2.Close(); }
                (window2,p)=Open(FullKind.Stopped); using(window2) { Require(window2.Fallback.First.Text==Launcher.TryFull && window2.Fallback.First.Accent,"after a failed start the first button tries again"); bool own=UiState.Load(new Install(root)).OwnWebFolder; window2.Fallback.First.PerformClick(); Require(p.Opened==1 && UiState.Load(new Install(root)).OwnWebFolder!=own,"trying again after a failed start"); }
                // A setup that did nothing: after a failed start that is no success, and for a broken WebView2 Windows' repair is offered.
                (window2,p)=Open(FullKind.Stopped); using(window2) { var bar=window2.Fallback; p.Registered=p.Loader=true; p.InstallWorks=false; p.Code=unchecked((int)0x80040828); bar.Second.PerformClick(); Pump(()=>bar.Second.Text==Launcher.Repair,"a setup after a failed start"); Require(!bar.Title.Text.Contains("ready") && bar.First.Text==Launcher.TryFull,"a setup that did nothing is called a success");
                    p.Programs.Add("larp"); bar.First.PerformClick(); Require(p.Opened==0 && bar.Detail.Text.Contains("Close the game") && bar.Second.Text==Launcher.Repair,"refused after that setup"); window2.Close(); }
                (window2,p)=Open(FullKind.Broken); using(window2) { var bar=window2.Fallback; p.Registered=true; p.InstallWorks=false; p.Code=unchecked((int)0x80040828); string page=null; p.Tools.OpenPage=a=>page=a; bar.First.PerformClick(); Pump(()=>bar.First.Text==Launcher.Repair,"a setup that does not repair"); bar.First.PerformClick(); Require(page=="ms-settings:appsfeatures","Windows' settings"); bar.Third.PerformClick(); Require(page==FullSetup.Page,"Microsoft's page");
                    p.Tools.OpenPage=_=>throw new System.ComponentModel.Win32Exception(2); bar.First.PerformClick(); Require(bar.Detail.Text.Contains("could not be opened") && bar.First.Text==Launcher.Repair,"settings that do not open"); window2.Close(); }
                // Closed in the middle of a setup.
                (window2,p)=Open(FullKind.Missing); bool ended=false; p.Net=async (q,s)=>{ try { await Task.Delay(Timeout.Infinite,s); } finally { ended=true; } return null; }; window2.Fallback.First.PerformClick(); Pump(()=>window2.Fallback.First.Text=="Cancel","loading"); window2.Close(); Pump(()=>ended,"closing during the setup"); window2.Dispose(); Application.DoEvents();
                return "PASS (1.3.58, fallback bar): "+looked+" pictures of its states measured at this PC's scaling and at 100, 150 and 200 percent, normal and smallest size, keyboard and pad, offline, cancel, success, refused while the game or an update runs, one launcher only.";
            } finally { DarkCombo.Headless=headless; WindowsFormsSynchronizationContext.AutoInstall=auto; SynchronizationContext.SetSynchronizationContext(context); }
        }
        static IEnumerable<Control> All(Control of) { return of.Controls.Cast<Control>().SelectMany(c=>All(c).Prepend(c)); }
        static Launcher Make(string root) { return new Launcher(new Install(root),new Profile(),null); }

        /// `--fallback-window-test <report>`: the real Photino window with this PC's WebView2, outside
        /// every screen, with a data folder WebView2 cannot use (a file stands in its place): it never
        /// comes up and the classic window follows. `--full-window-test <report>`: one that works. (Two
        /// starts, because Photino runs its message loop once in a process.) Not part of the usual tests,
        /// because they start WebView2. They install and change nothing.
        internal static void RealWindow(string report,bool works) {
            string root=Path.Combine(Path.GetDirectoryName(Path.GetFullPath(report)),"fallback-real-"+Guid.NewGuid().ToString("N")); Directory.CreateDirectory(root);
            var lines=new List<string>(); WebHost.TestAside=true;
            try {
                var full=FullSetup.Look(new SetupTools(),false,null); lines.Add("This PC: "+full.Kind+". "+full.Why);
                // Without WebView2 Photino would fetch and run its installer: never from a test.
                Require(full.Fine,"this test needs a PC with WebView2");
                var install=new Install(root); var profile=new Profile(); string file=Path.Combine(root,"in-the-way"); File.WriteAllText(file,"");
                if(!works) {
                var before=Folders(); full.Folder=file; WebHost.Patience=TimeSpan.FromSeconds(5); var watch=Stopwatch.StartNew();
                WebHost.Run(install,profile,null,false,full); lines.Add("Broken data folder: "+full.Kind+" after "+watch.ElapsedMilliseconds+" ms. "+full.Why);
                Require(full.Kind==FullKind.Stopped && !DarkCombo.Headless && !Application.OpenForms.Cast<Form>().Any() && !Folders().Except(before).Any(),"a window that never came up is not undone");
                var pc=new Pc(root); using(var classic=Make(root)) {
                    classic.StartPosition=FormStartPosition.Manual; classic.Location=new Point(-20000,-20000); classic.ShowFallback(full,pc.Tools); bool seen=false; string said=null;
                    var close=new System.Windows.Forms.Timer { Interval=700 }; close.Tick+=(s,e)=>{ seen=classic.Visible && classic.PlayButton.Visible; said=classic.Fallback.Title.Text; close.Stop(); classic.Close(); }; close.Start();
                    Application.Run(classic); Require(seen,"the classic window does not stay open after it"); lines.Add("Classic window after it: open, bar \""+said+"\"");
                }
                } else {
                full.Folder=Path.Combine(root,"data"); var watch=Stopwatch.StartNew(); bool spoke=false;
                WebHost.TestOpened=handle=>{ spoke=true; Require(WebHost.HasBrowser(full.Folder) && File.Exists(Path.Combine(full.Folder,"EBWebView","lockfile")),"the browser of a window that works is not seen"); Require(!Directory.EnumerateFiles(install.Temp(profile),"launcher-opening-*").Any(),"the mark of a start stays behind"); lines.Add("Working folder: the page spoke after "+watch.ElapsedMilliseconds+" ms"); var later=new System.Windows.Forms.Timer { Interval=500 }; later.Tick+=(s,e)=>{ later.Dispose(); SendClose(handle); }; later.Start(); };
                WebHost.Run(install,profile,null,false,full); Require(spoke && full.Fine,"a window that works: "+full.Why);
                }
                File.WriteAllLines(report,lines.Prepend("PASS"));
            } finally {
                WebHost.TestAside=false; WebHost.TestOpened=null; if(!works) { Thread.Sleep(1000); WebHost.EndBrowser(); }
                for(int i=0;i<40;i++) try { Directory.Delete(root,true); break; } catch(IOException) { Thread.Sleep(250); } catch(UnauthorizedAccessException) { Thread.Sleep(250); }   // WebView2 lets go of its folder a little later
            }
        }
        static HashSet<string> Folders() { return Directory.EnumerateDirectories(Path.GetTempPath(),"Liveleek-Web-*").ToHashSet(); }
        [System.Runtime.InteropServices.DllImport("user32.dll")] static extern bool PostMessage(IntPtr window,uint message,IntPtr a,IntPtr b);
        static void SendClose(IntPtr window) { PostMessage(window,0x0010,IntPtr.Zero,IntPtr.Zero); }
    }

    internal sealed partial class Launcher {
        // For FallbackTests.
        internal Button PlayButton { get { return play; } }
        internal Panel PageArea { get { return main; } }
        internal void GoTo(string name) { ShowPage(name); }
        internal void ScaleForTest(int dpi) { ScaleForPreview(dpi); }
        /// Another bar in the same window; at another scaling with its fonts in that size.
        internal void NextView(string view,int dpi) {
            Fallback?.Dispose(); ShowFallbackView(view); if(dpi<=0) return;
            Fallback.TestDpi=dpi; foreach(Control c in Fallback.Controls) c.Font=new Font(c.Font.FontFamily,c.Font.Size*dpi/DeviceDpi,c.Font.Style); Fallback.PerformLayout();
        }
        internal bool PadReaches(Control target) { return Fallback!=null && ControllerTargets(Fallback).Contains(target); }
    }
}
