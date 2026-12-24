using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

namespace Liveleek {
    /// What keeps the full launcher (Photino on Microsoft Edge WebView2) from opening on this PC.
    internal enum FullKind {
        /// It can open.
        Fine,
        /// WebView2 is neither registered nor found by its loader.
        Missing,
        /// WebView2 is registered, but its loader finds nothing it can start.
        Broken,
        /// Everything was there and the window still did not come up (WebHost.Run).
        Stopped,
        /// One of the launcher's own two native files cannot be loaded.
        Files,
        /// No folder can be written for the window's own data.
        Folder
    }
    internal sealed class FullState {
        internal FullKind Kind;
        /// For the log, and in words for the bar where the bar can use it.
        internal string Why="";
        /// Where WebView2 keeps the window's data; null leaves Photino's own folder.
        internal string Folder;
        internal bool Fine { get { return Kind==FullKind.Fine; } }
        internal void Stop(string why) { Kind=FullKind.Stopped; Why=why; }
    }

    /// Everything the setup asks of the PC. A test puts its own answers here, so that no test
    /// touches this PC's WebView2, runs an installer or needs the internet.
    internal sealed class SetupTools {
        internal Func<bool> Registered=Program.WebView2Installed;
        /// WebView2's own loader: 0 and a version, or an error code.
        internal Func<(int Code,string Version)> Loader=FullSetup.AskLoader;
        /// Null when the launcher's native window file loads, else why not.
        internal Func<string> Files=FullSetup.PhotinoFile;
        internal Func<string,bool> Writable=FullSetup.CanWrite;
        internal Func<HttpMessageHandler> Handler=()=>new HttpClientHandler { AllowAutoRedirect=false };
        /// Null when Microsoft signed the file, else why it is refused.
        internal Func<string,string> Refused=MicrosoftSignature.Refused;
        /// Started the way Explorer would: without asking for administrator rights. If Microsoft's
        /// program itself asks for them, Windows shows its own question.
        internal Func<string,string,Process> Start=(file,arguments)=>
            Process.Start(new ProcessStartInfo(file,arguments) { UseShellExecute=true, WorkingDirectory=Path.GetDirectoryName(file) });
        internal Action<string> OpenPage=address=>Process.Start(new ProcessStartInfo(address) { UseShellExecute=true })?.Dispose();
        /// Whether a program of that name runs.
        internal Func<string,bool> Runs=FullSetup.ProgramRuns;
        /// Starts the launcher anew.
        internal Action<string> OpenLauncher=arguments=> {
            using(var started=Process.Start(new ProcessStartInfo(Environment.ProcessPath,arguments) { UseShellExecute=false, WorkingDirectory=AppContext.BaseDirectory }))
                if(started==null) throw new InvalidOperationException("Windows did not start it.");
        };
        internal Action<string> Log=_=>{ };
        /// Microsoft's setup when it is already at work, begun by an earlier launcher or another program.
        internal Func<Process> Other=FullSetup.RunningSetup;
        internal Func<bool> Elevated=()=>Environment.IsPrivilegedProcess;
        internal string TempRoot=Path.GetTempPath();
        internal TimeSpan DownloadLimit=TimeSpan.FromMinutes(3), InstallLimit=TimeSpan.FromMinutes(10), LookLimit=TimeSpan.FromSeconds(6);
    }

    internal enum SetupEnd { Ready, Cancelled, Failed }
    internal sealed class SetupResult {
        internal SetupEnd End; internal string Text;
        /// Microsoft's program ran to its end and did not help: the same again may not help either.
        internal bool Ran;
        internal SetupResult(SetupEnd end,string text,bool ran=false) { End=end; Text=text; Ran=ran; }
    }

    /// Finds out whether the full launcher can open, and sets up WebView2 when the player asks.
    /// Microsoft's page on it: https://learn.microsoft.com/microsoft-edge/webview2/concepts/distribution
    /// (the bootstrapper, "/silent /install", per-user unless started elevated, the registry keys
    /// and the loader's call). That page gives no exit codes: the end is judged by looking again.
    internal sealed class FullSetup {
        /// The bootstrapper behind "Get the Link" on Microsoft's download page; the Liveleek
        /// installer uses the same one, and so does Photino.
        internal const string Link="https://go.microsoft.com/fwlink/p/?LinkId=2124703";
        internal const string Page="https://developer.microsoft.com/en-us/microsoft-edge/webview2/";
        internal const string Switches="/silent /install";
        /// It is 2 MB (December 2026).
        internal const long SizeLimit=16L<<20;
        internal const string OpenArgument="--open-full";
        const string FolderPrefix="Liveleek-WebView2-Setup-";

        // ---- is it there? ----------------------------------------------------------------------

        [DllImport("WebView2Loader.dll")] static extern int GetAvailableCoreWebView2BrowserVersionString([MarshalAs(UnmanagedType.LPWStr)] string folder,out IntPtr version);
        internal static (int,string) AskLoader() {
            int code=GetAvailableCoreWebView2BrowserVersionString(null,out IntPtr text);
            try { return (code,text==IntPtr.Zero ? null : Marshal.PtrToStringUni(text)); }
            finally { Marshal.FreeCoTaskMem(text); }
        }
        internal static string PhotinoFile() {
            try { NativeLibrary.Load("Photino.Native",typeof(Photino.NET.PhotinoWindow).Assembly,null); return null; }
            catch(Exception e) when(!(e is OutOfMemoryException)) { return e.Message; }
        }
        internal static bool CanWrite(string folder) {
            try {
                Directory.CreateDirectory(folder);
                string probe=Path.Combine(folder,"liveleek-"+Guid.NewGuid().ToString("N")+".tmp");
                using(new FileStream(probe,FileMode.CreateNew,FileAccess.Write,FileShare.None,1,FileOptions.DeleteOnClose)) { }
                return true;
            } catch(IOException) { return false; } catch(UnauthorizedAccessException) { return false; } catch(ArgumentException) { return false; } catch(NotSupportedException) { return false; }
        }
        internal static bool ProgramRuns(string name) {
            bool found=false;
            foreach(var p in Process.GetProcessesByName(name)) using(p) try { found|=!p.HasExited; } catch(Win32Exception) { found=true; } catch(InvalidOperationException) { }
            return found;
        }
        /// Photino's folder, which every program built on it shares.
        internal static string SharedFolder { get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"Photino"); } }
        internal static string OwnFolder { get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"Liveleek","WebView2"); } }

        /// This has to come before Photino makes its window: when the loader finds no WebView2, Photino
        /// downloads and runs Microsoft's installer by itself, without a question and without looking at
        /// its signature (Photino.Native 4.0.22).
        internal static FullState Look(SetupTools tools,bool ownFolder,string temp) {
            var state=new FullState();
            bool registered=tools.Registered();
            try {
                var (code,version)=tools.Loader();
                state.Why="registered: "+(registered ? "yes" : "no")+", loader: "+(code==0 && !String.IsNullOrWhiteSpace(version) ? version : "none, "+Hex(code));
                if(code!=0 || String.IsNullOrWhiteSpace(version)) { state.Kind=registered ? FullKind.Broken : FullKind.Missing; return state; }
            } catch(Exception e) when(!(e is OutOfMemoryException)) {   // whatever it is, the classic window has to open
                state.Kind=FullKind.Files; state.Why="WebView2Loader.dll: "+e.Message; return state;
            }
            string file=tools.Files();
            if(file!=null) { state.Kind=FullKind.Files; state.Why="Photino.Native.dll: "+file; return state; }
            var folders=new List<string> { SharedFolder, OwnFolder, Path.Combine(tools.TempRoot,"Liveleek-WebView2") };
            if(!String.IsNullOrEmpty(temp)) folders.Add(Path.Combine(temp,"webview2"));
            if(ownFolder) folders.RemoveAt(0);
            string folder=folders.FirstOrDefault(tools.Writable);
            if(folder==null) { state.Kind=FullKind.Folder; state.Why="cannot write "+String.Join(", ",folders); return state; }
            if(folder!=SharedFolder) { state.Folder=folder; state.Why+=", window data in "+folder; }
            return state;
        }
        internal static string Hex(int code) { return "0x"+code.ToString("X8",CultureInfo.InvariantCulture); }

        /// One line in launcher-window.log: in the logs folder once there is one (making it would
        /// tell the next start that this is no first start), before that in the temp folder.
        internal static void Log(Install install,Profile profile,string line) {
            try {
                string folder=install.Logs(profile);
                if(!Directory.Exists(folder)) Directory.CreateDirectory(folder=install.Temp(profile));
                string file=Path.Combine(folder,"launcher-window.log");
                if(File.Exists(file) && new FileInfo(file).Length>256*1024) File.Delete(file);
                File.AppendAllText(file,DateTime.Now.ToString("yyyy-MM-dd HH:mm:ss",CultureInfo.InvariantCulture)+"  "+BuildIdentity.Version+"  "+line.Replace("\r"," ").Replace("\n"," ")+Environment.NewLine,new UTF8Encoding(false));
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(ArgumentException) { } catch(NotSupportedException) { }
        }

        // ---- a full launcher that dies while it opens ---------------------------------------------

        /// A crash in WebView2's own code ends the launcher with no exception to catch. So a small file
        /// named after this process stands in the temp folder until the page's first word or an orderly
        /// end (WebHost.Run); found at a start with its process gone, the classic window opens, once.
        const string OpeningPrefix="launcher-opening-";
        internal static string Opening(string temp) {
            try {
                Directory.CreateDirectory(temp); string file=Path.Combine(temp,OpeningPrefix+Me().Replace(' ','-'));
                File.WriteAllBytes(file,new byte[0]); return file;
            } catch(IOException) { return null; } catch(UnauthorizedAccessException) { return null; } catch(ArgumentException) { return null; } catch(NotSupportedException) { return null; }
        }
        internal static bool Opened(string file) {
            if(file==null) return false;
            try { File.Delete(file); return true; } catch(IOException) { return false; } catch(UnauthorizedAccessException) { return false; }
        }
        internal static bool Died(string temp) {
            bool died=false;
            try {
                if(!Directory.Exists(temp)) return false;
                foreach(string file in Directory.GetFiles(temp,OpeningPrefix+"*")) {
                    var name=Path.GetFileName(file).Substring(OpeningPrefix.Length).Split('-');
                    // One that cannot be removed does not count: it would keep the full launcher away for good.
                    if(name.Length==2 && OldGone(name[0],name[1],TimeSpan.Zero) && Opened(file)) died=true;
                }
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(ArgumentException) { } catch(NotSupportedException) { }
            return died;
        }

        // ---- opening the full launcher from the classic window -----------------------------------

        internal static string OpenArguments() { return OpenArgument+" "+Me(); }
        static string Me() { using(var me=Process.GetCurrentProcess()) return me.Id+" "+me.StartTime.ToUniversalTime().Ticks; }
        /// After a full window that never came up, the classic one opens in a process of its own: in the
        /// old one WebView2 goes on trying, and puts its own error box over the classic window (seen
        /// with a data folder that cannot be made). It never tries the full launcher, so there is no loop.
        internal const string ClassicArgument="--classic-after";
        internal static string ClassicArguments(string why) { return ClassicArgument+" "+Me()+" "+Convert.ToBase64String(Encoding.UTF8.GetBytes(why.Length>400 ? why.Substring(0,400) : why)); }
        /// Null when `args` are not those; waits for the old process and ends what it left of WebView2.
        internal static FullState ClassicAfter(string[] args) {
            if(args.Length!=4 || args[0]!=ClassicArgument) return null;
            var state=new FullState(); string why;
            try { why=Encoding.UTF8.GetString(Convert.FromBase64String(args[3])); } catch(FormatException) { why=""; }
            state.Stop(why); OldGone(args[1],args[2],TimeSpan.FromSeconds(30));
            if(Int32.TryParse(args[1],out int old) && Int64.TryParse(args[2],out long since)) WebHost.EndBrowser(old,since);
            return state;
        }
        /// The new launcher waits until the classic window's process is gone, so there are never two.
        /// False when it stays: then the new one ends and the old one is still there to use.
        internal static bool OldGone(string id,string started,TimeSpan patience) {
            if(!Int32.TryParse(id,out int number) || !Int64.TryParse(started,out long ticks)) return true;
            try {
                using(var old=Process.GetProcessById(number))
                    return old.StartTime.ToUniversalTime().Ticks!=ticks || old.WaitForExit(patience);
            } catch(ArgumentException) { return true; } catch(InvalidOperationException) { return true; } catch(Win32Exception) { return true; }
        }

        // ---- setting it up -----------------------------------------------------------------------

        readonly SetupTools tools;
        /// Microsoft's program, when the player stopped waiting for it. It is not ended half way, and
        /// no second one is started beside it.
        Process earlier;
        /// Whether Microsoft's program is at work now, so that "Cancel" can only mean "stop waiting".
        internal bool Installing { get; private set; }
        internal FullSetup(SetupTools tools) { this.tools=tools; }

        /// Only an address that is https and Microsoft's, on the first request and after every redirect.
        internal static bool Trusted(Uri address) {
            return address!=null && address.IsAbsoluteUri && address.Scheme==Uri.UriSchemeHttps && address.IsDefaultPort && address.UserInfo.Length==0 &&
                (address.IdnHost.Equals("microsoft.com",StringComparison.OrdinalIgnoreCase) || address.IdnHost.EndsWith(".microsoft.com",StringComparison.OrdinalIgnoreCase));
        }

        const string SetupName="MicrosoftEdgeWebview2Setup";
        internal static Process RunningSetup() {
            Process found=null; int session; using(var me=Process.GetCurrentProcess()) session=me.SessionId;
            foreach(var p in Process.GetProcessesByName(SetupName)) {
                // WaitForExit also asks whether this launcher may wait for it at all.
                try { if(found==null && p.SessionId==session && !p.WaitForExit(0)) { found=p; continue; } } catch(Win32Exception) { } catch(InvalidOperationException) { }
                p.Dispose();
            }
            return found;
        }
        static string WindowsTemp { get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Windows),"Temp"); } }
        /// A new folder for the download. When Liveleek runs as administrator, the setup does too, and a
        /// program without those rights could put a DLL beside it: then only administrators can write there,
        /// and it lies in Windows' own temp folder, where others cannot rename it either.
        string NewFolder() {
            bool elevated=tools.Elevated(); string folder=Path.Combine(elevated ? WindowsTemp : tools.TempRoot,FolderPrefix+Guid.NewGuid().ToString("N"));
            if(elevated) AdminsOnly(folder,true); else Directory.CreateDirectory(folder);
            return folder;
        }
        internal static void AdminsOnly(string folder,bool owned) {
            var admins=new SecurityIdentifier(WellKnownSidType.BuiltinAdministratorsSid,null); var rights=new DirectorySecurity(); rights.SetAccessRuleProtection(true,false);
            foreach(var who in new[]{ admins, new SecurityIdentifier(WellKnownSidType.LocalSystemSid,null) })
                rights.AddAccessRule(new FileSystemAccessRule(who,FileSystemRights.FullControl,InheritanceFlags.ContainerInherit|InheritanceFlags.ObjectInherit,PropagationFlags.None,AccessControlType.Allow));
            if(owned) rights.SetOwner(admins);
            new DirectoryInfo(folder).Create(rights);
        }
        /// Downloads left by a launcher that was closed while Microsoft's setup ran. Younger ones may
        /// still be another launcher's; one that runs cannot be deleted.
        internal static void Tidy(string root=null) {
            foreach(string at in root!=null ? new[]{ root } : new[]{ Path.GetTempPath(), WindowsTemp })
                try { foreach(string left in Directory.GetDirectories(at,FolderPrefix+"*")) if(DateTime.UtcNow-Directory.GetCreationTimeUtc(left)>TimeSpan.FromMinutes(15)) Remove(left); }
                catch(IOException) { } catch(UnauthorizedAccessException) { }
        }

        /// `progress` gets 0 to 100, or -1 while it cannot be known, and a line. It is called on the
        /// thread that called this; nothing here holds that thread up.
        internal async Task<SetupResult> Run(Action<int,string> progress,CancellationToken stop) {
            string folder=null; Process running=earlier; earlier=null;
            try {
                if(running==null) { running=await Task.Run(tools.Other); if(running!=null) tools.Log("setup: waiting for the one that already runs"); }
                if(running==null) {
                    folder=NewFolder();
                    string file=Path.Combine(folder,SetupName+".exe");
                    progress(0,"Downloading Microsoft's WebView2 setup…");
                    await Download(file,progress,stop);
                    progress(-1,"Checking Microsoft's signature…");
                    // Held open for reading until it runs: nothing can put another file in its place
                    // between the check and the start.
                    using(var held=new FileStream(file,FileMode.Open,FileAccess.Read,FileShare.Read)) {
                        string refused=await Task.Run(()=>tools.Refused(file));
                        stop.ThrowIfCancellationRequested();
                        if(refused!=null) { tools.Log("setup refused: "+refused); return Fail("The downloaded setup is not signed by Microsoft ("+refused+"), so it was not run. Something between this PC and Microsoft may have changed it."); }
                        // Off the window's thread: Windows may show a question of its own meanwhile.
                        running=await Task.Run(()=>tools.Start(file,Switches));
                    }
                    if(running==null) return Fail("Windows did not start Microsoft's setup.");
                }
                Installing=true;
                progress(-1,"Microsoft's setup is downloading and installing WebView2. This can take a few minutes…");
                using(var limit=CancellationTokenSource.CreateLinkedTokenSource(stop)) {
                    limit.CancelAfter(tools.InstallLimit);
                    try { await running.WaitForExitAsync(limit.Token); }
                    catch(OperationCanceledException) {
                        Installing=false; earlier=running; running=null; string left=folder; folder=null;
                        _=earlier.WaitForExitAsync().ContinueWith(_=>Remove(left),TaskScheduler.Default);
                        tools.Log("setup: stopped waiting"+(stop.IsCancellationRequested ? " (asked to)" : " (time limit)"));
                        return stop.IsCancellationRequested
                            ? new SetupResult(SetupEnd.Cancelled,"Liveleek no longer waits. Microsoft's setup may still finish by itself. Try again looks at it once more.")
                            : Fail("Microsoft's setup is taking longer than "+(int)Math.Ceiling(tools.InstallLimit.TotalMinutes)+" minutes. It may still finish by itself. Try again goes on waiting for it.");
                    }
                }
                int code=running.ExitCode;
                progress(-1,"Looking for WebView2…");
                // The loader decides, as in Look: Photino opens with what it finds. The key is for the log.
                var waited=Stopwatch.StartNew(); bool registered; int loader; string version;
                while(true) {
                    (registered,loader,version)=await Task.Run(()=> { var found=tools.Loader(); return (tools.Registered(),found.Code,found.Version); });
                    if(loader==0 && !String.IsNullOrWhiteSpace(version) || waited.Elapsed>=tools.LookLimit) break;
                    await Task.Delay(400);
                }
                bool there=loader==0 && !String.IsNullOrWhiteSpace(version);
                tools.Log("setup ended with "+Hex(code)+"; registered: "+(registered ? "yes" : "no")+", loader: "+(there ? version : "none, "+Hex(loader)));
                if(there) return new SetupResult(SetupEnd.Ready,code==0 ? "" : "Microsoft's setup ended with code "+Hex(code)+", but WebView2 is there.");
                return new SetupResult(SetupEnd.Failed,code==0 ? "Microsoft's setup finished, but Windows still cannot find WebView2. Restarting Windows may help." : Explain(code),true);
            }
            catch(OperationCanceledException) {
                return stop.IsCancellationRequested ? new SetupResult(SetupEnd.Cancelled,"Cancelled. Nothing was installed.") : Fail("Microsoft's server did not answer in time. Check the internet connection.");
            }
            catch(Exception e) when(!(e is OutOfMemoryException)) {
                tools.Log("setup failed: "+e.GetType().Name+": "+e.GetBaseException().Message);
                return Fail(Explain(e));
            }
            finally { Installing=false; running?.Dispose(); if(folder!=null) Remove(folder); }
        }
        static SetupResult Fail(string text) { return new SetupResult(SetupEnd.Failed,text); }
        static void Remove(string folder) {
            if(folder==null) return;
            try { if(Directory.Exists(folder)) Directory.Delete(folder,true); } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }

        async Task Download(string file,Action<int,string> progress,CancellationToken stop) {
            using(var limit=CancellationTokenSource.CreateLinkedTokenSource(stop))
            using(var client=new HttpClient(tools.Handler()) { Timeout=Timeout.InfiniteTimeSpan }) {
                limit.CancelAfter(tools.DownloadLimit);
                // A generic client name only: nothing about the player or the PC.
                client.DefaultRequestHeaders.UserAgent.ParseAdd("Liveleek-Launcher");
                var address=new Uri(Link);
                for(int hop=0;;hop++) {
                    if(!Trusted(address)) throw new SetupException("The download was sent on to "+address.Host+", which is not Microsoft's, so it was stopped.");
                    using(var response=await client.GetAsync(address,HttpCompletionOption.ResponseHeadersRead,limit.Token)) {
                        int status=(int)response.StatusCode;
                        if(status>=300 && status<400 && response.Headers.Location!=null) {
                            if(hop>=8) throw new SetupException("Microsoft's download link leads in a circle. Try again later.");
                            address=new Uri(address,response.Headers.Location); continue;
                        }
                        if(status==401 || status==403 || status==407 || status==451) throw new SetupException("The network this PC is on does not allow the download (HTTP "+status+").");
                        if(status!=200) throw new SetupException("Microsoft's server answered with an error (HTTP "+status+"). Try again later.");
                        long? total=response.Content.Headers.ContentLength;
                        if(total>SizeLimit) throw new SetupException(TooLarge);
                        using(var input=await response.Content.ReadAsStreamAsync(limit.Token))
                        using(var output=new FileStream(file,FileMode.CreateNew,FileAccess.Write,FileShare.None,1<<16,true)) {
                            var buffer=new byte[1<<16]; long done=0; int n;
                            while((n=await input.ReadAsync(buffer,0,buffer.Length,limit.Token))>0) {
                                done+=n;
                                if(done>SizeLimit) throw new SetupException(TooLarge);
                                await output.WriteAsync(buffer,0,n,limit.Token);
                                progress(total>0 ? (int)Math.Min(100,done*100/total.Value) : -1,"Downloading Microsoft's WebView2 setup…");
                            }
                            if(done==0 || total.HasValue && done!=total) throw new SetupException("The download broke off. Check the internet connection.");
                        }
                        return;
                    }
                }
            }
        }
        const string TooLarge="The download is much larger than Microsoft's setup should be, so it was stopped.";
        /// A reason that is already in plain words.
        sealed class SetupException : Exception { internal SetupException(string text) : base(text) { } }

        internal static string Explain(Exception error) {
            for(var e=error;e!=null;e=e.InnerException) {
                if(e is SetupException) return e.Message;
                if(e is Win32Exception w && !(e is SocketException)) {
                    switch(w.NativeErrorCode) {
                        case 1223: return "Windows asked for permission and the answer was no, so WebView2 was not installed.";
                        case 1260: return "A rule set by this PC's administrator does not allow Microsoft's setup to run.";
                        case 225: case 226: return "The virus protection on this PC stopped Microsoft's setup.";
                        case 5: return "Windows did not allow Microsoft's setup to run (access denied).";
                    }
                }
                if(e is System.Security.Authentication.AuthenticationException) return "A secure connection to Microsoft could not be made. Check this PC's date and time, and any filter on the network.";
                if(e is SocketException) return "Microsoft could not be reached. This PC seems to be offline, or a firewall blocks it.";
                if(e is IOException io && ((io.HResult & 0xFFFF)==112 || (io.HResult & 0xFFFF)==39)) return "There is not enough free space for the download on the drive with the temporary files.";
            }
            if(error is HttpRequestException || error is HttpIOException) return "Microsoft could not be reached. This PC seems to be offline, or a firewall blocks it.";
            return "It did not work: "+error.GetBaseException().Message;
        }
        /// The exit codes are Windows and Edge Update error numbers; Microsoft does not list them for
        /// this program, so only those whose meaning is plain are put into words.
        internal static string Explain(int code) {
            uint c=(uint)code; string say;
            if(c==0x80040812) say="A rule set by this PC's administrator does not allow WebView2 to be installed";
            else if(c>=0x80072EE0 && c<=0x80072FFF) say="Microsoft's setup could not reach the internet";
            else if(c==0x80070005 || c==5) say="Windows did not allow Microsoft's setup to make its changes";
            else if(c==0x800704C7 || c==1223) say="Microsoft's setup was cancelled";
            else if(c==0x80070070 || c==112) say="There is not enough free space on the Windows drive";
            else say="Microsoft's setup could not install WebView2";
            return say+" (code "+Hex(code)+").";
        }
    }

    /// Whether a program is really from Microsoft: Windows checks the Authenticode signature over the
    /// whole file and its chain (WinVerifyTrust), and of that same check the signer is asked for his
    /// name and for a chain that ends in Microsoft's own root. A certificate that only calls itself
    /// Microsoft's does not pass.
    internal static class MicrosoftSignature {
        [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)]
        struct TrustFile { public uint Size; [MarshalAs(UnmanagedType.LPWStr)] public string Path; public IntPtr File, Subject; }
        [StructLayout(LayoutKind.Sequential)]
        struct TrustData {
            public uint Size; public IntPtr Policy, Sip; public uint Ui, Revocation, Choice; public IntPtr File; public uint Action; public IntPtr State;
            public IntPtr Url; public uint Flags, Context; public IntPtr Settings;
        }
        [StructLayout(LayoutKind.Sequential)] struct PolicyAsk { public uint Size, Flags; public IntPtr Extra; }
        [StructLayout(LayoutKind.Sequential)] struct PolicyAnswer { public uint Size, Error; public int Chain, Element; public IntPtr Extra; }
        /// The start of CRYPT_PROVIDER_SGNR and CRYPT_PROVIDER_CERT (wintrust.h).
        [StructLayout(LayoutKind.Sequential)]
        struct Signer {
            public uint Size, TimeLow, TimeHigh, Certificates; public IntPtr Chain; public uint Type; public IntPtr Info; public uint Error, Counters; public IntPtr CounterSigners, Context;
        }
        [StructLayout(LayoutKind.Sequential)] struct SignerCertificate { public uint Size; public IntPtr Certificate; }
        [DllImport("wintrust.dll")] static extern int WinVerifyTrust(IntPtr window,ref Guid action,ref TrustData data);
        [DllImport("wintrust.dll")] static extern IntPtr WTHelperProvDataFromStateData(IntPtr state);
        [DllImport("wintrust.dll")] static extern IntPtr WTHelperGetProvSignerFromChain(IntPtr data,uint signer,bool counter,uint which);
        [DllImport("crypt32.dll")] static extern bool CertVerifyCertificateChainPolicy(IntPtr policy,IntPtr chain,ref PolicyAsk ask,ref PolicyAnswer answer);

        internal static string Refused(string path) {
            var action=new Guid("00AAC56B-CD44-11d0-8CC2-00C04FC295EE");   // WINTRUST_ACTION_GENERIC_VERIFY_V2
            IntPtr file=Marshal.AllocHGlobal(Marshal.SizeOf<TrustFile>());
            Marshal.StructureToPtr(new TrustFile { Size=(uint)Marshal.SizeOf<TrustFile>(), Path=path },file,false);
            // No window, no revocation lists (they need the internet and may hang), this one file, keep the state.
            var data=new TrustData { Size=(uint)Marshal.SizeOf<TrustData>(), Ui=2, Revocation=0, Choice=1, File=file, Action=1, Flags=0x10 };
            try {
                int result=WinVerifyTrust(new IntPtr(-1),ref action,ref data);
                if(result!=0) return (uint)result==0x800B0100 ? "it has no signature" : (uint)result==0x80096010 ? "it was changed after it was signed" : "its signature is not valid, "+FullSetup.Hex(result);
                IntPtr provider=WTHelperProvDataFromStateData(data.State), found=provider==IntPtr.Zero ? IntPtr.Zero : WTHelperGetProvSignerFromChain(provider,0,false,0);
                if(found==IntPtr.Zero) return "its signer cannot be read";
                var signer=Marshal.PtrToStructure<Signer>(found);
                if(signer.Chain==IntPtr.Zero || signer.Context==IntPtr.Zero) return "its signer cannot be read";
                using(var certificate=new System.Security.Cryptography.X509Certificates.X509Certificate2(Marshal.PtrToStructure<SignerCertificate>(signer.Chain).Certificate)) {
                    string company=certificate.SubjectName.EnumerateRelativeDistinguishedNames().Where(n=>!n.HasMultipleElements && n.GetSingleElementType().Value=="2.5.4.10").Select(n=>n.GetSingleElementValue()).FirstOrDefault();
                    if(company!="Microsoft Corporation") return "it is signed by "+(String.IsNullOrWhiteSpace(company) ? "someone else" : company);
                }
                // CERT_CHAIN_POLICY_MICROSOFT_ROOT, for the older root and for the one of 2011 (0x20000; 0x10000 would let test roots through).
                foreach(uint flags in new uint[]{ 0, 0x00020000 }) {
                    var ask=new PolicyAsk { Size=(uint)Marshal.SizeOf<PolicyAsk>(), Flags=flags }; var answer=new PolicyAnswer { Size=(uint)Marshal.SizeOf<PolicyAnswer>() };
                    if(CertVerifyCertificateChainPolicy((IntPtr)7,signer.Context,ref ask,ref answer) && answer.Error==0) return null;
                }
                return "its certificate does not come from Microsoft";
            } finally {
                data.Action=2; WinVerifyTrust(new IntPtr(-1),ref action,ref data);
                Marshal.DestroyStructure<TrustFile>(file); Marshal.FreeHGlobal(file);
            }
        }
    }
}
