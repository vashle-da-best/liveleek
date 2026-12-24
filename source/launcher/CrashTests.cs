using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;
using System.Windows.Forms;

namespace Liveleek {
    // The crash report without a game: log lines as the runtime writes them, made-up private data,
    // and Windows' own cmd.exe standing where the game would.
    internal static class CrashTests {
        internal const string Said="every kind of end judged from log, code and Windows' events, normal ends silent, private data taken out, both forms within their length, logs that are missing, locked, damaged, cut or huge.";
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Crash report: "+message); }

        // ---- lines as they are -----------------------------------------------------------------

        const string Head="Liveleek 1.3.58.ribbit · Xbox Series X · RT on · 3440x1440 · 170 Hz\n";
        static string Info(string at,string target,string text,string level=" INFO") { return "\x1b[2m2026-12-22T"+at+".007976Z\x1b[0m \x1b[32m"+level+"\x1b[0m \x1b[2m"+target+"\x1b[0m\x1b[2m:\x1b[0m "+text+"\n"; }
        static string Field(string name,string value) { return " \x1b[3m"+name+"\x1b[0m\x1b[2m=\x1b[0m"+value; }
        internal static readonly string Begin=Head+"Mod Trainer loaded (F:\\Games\\Jane Doe\\Liveleek\\mods\\profiles\\my own\\live\\mods\\Trainer.asi).\n"+
            "build          Xbox Series master (b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93)\n"+
            Info("02:15:12","larp_gpu::host","host device: selected high-performance adapter"+Field("adapter","NVIDIA GeForce RTX 5070")+Field("vendor","0x10de")+Field("vram_mb","11943"));
        internal static readonly string Play=Begin+
            Info("02:20:01","larp_gpu::queue","queues: a wait for a memory value was not met at a present; the queue runs on"+Field("queue","0x8016a10000")," WARN")+
            Info("02:20:02","larp_gpu::queue","queues: a wait for a memory value was not met at a present; the queue runs on"+Field("queue","0x8016a20000")," WARN")+
            Info("02:20:05","larp_gpu::host","21.7 fps, 46.1 ms/frame (5.1 ms preparing), 6477 draws/frame; the card about 100% busy")+
            Info("02:20:05","larp_gpu::host","  card memory, the system's count: the card's own in use 8916 MB of a budget of 10483 MB");
        static readonly string Closed=Info("02:21:00","larp_hle::modules::lifecycle","title: constraining then suspending (window closed)")+Info("02:21:01","larp_hle::modules::lifecycle","title: ending (suspended)");
        internal static string Lost(string code,string words="The GPU will not respond to more commands.") { return "larp: host GPU failure: host GPU device removed after 1 submissions sent ahead of 17 lists; no breadcrumbs: device-removed data is off; device removed: "+words+" ("+code+"); no debug layer messages\n"; }
        static readonly string Fault="larp: unhandled exception 0xc0000005 at larp-image-b99f876b74d4a77f.dll+0x577d579 (read 0x13: nothing mapped there)\n  rax 0x0 rbx 0x18 rcx 0x1 rdx 0xd05c00000001\n  r8 0xffffffff00000000 r9 0x0\n"+
            "  #0  larp-image-b99f876b74d4a77f.dll+0x577d579\n  #1  KERNEL32.DLL+0x30033\n  #2  ntdll.dll+0x874b0\n";
        static string At(string module,string code="c0000005",string detail="(read 0x13: nothing mapped there)") { return "larp: unhandled exception 0x"+code+" at "+module+" "+detail+"\n"; }
        const int Removed=unchecked((int)0x887A0005), FastFail=unchecked((int)0xC0000409);

        static CrashVerdict Verdict(string log,int? code,CrashEvent said=null,bool detached=false,string entry=null,bool mods=false,bool diagnostic=false,bool quiet=false) {
            return CrashJudge.Judge(new CrashCase { Code=code, Detached=detached, Quiet=quiet, Event=said, Log=CrashScan.Text(log), Entry=entry==null ? null : CrashScan.Text(entry), ModsOn=mods, Diagnostic=diagnostic });
        }
        static void Endings() {
            void Is(string kind,string what,string log,int? code,CrashEvent said=null,bool detached=false,string entry=null) {
                var v=Verdict(log,code,said,detached,entry);
                Require((v==null ? "-" : v.Kind)==kind,what+": "+(v==null ? "silent" : v.Kind+" ("+v.What+")")+" instead of "+kind);
                if(v!=null) Require(v.What.Length>0 && v.Reason.Length>0 && v.Advice.Count is 1 or 2 && v.Known==(v.Reason!=CrashJudge.Unknown),what+": its words");
            }
            // ---- meant: nothing, whatever the code
            Is("-","closed",Play+Closed,0); Is("-","closed, slow",Play+Closed,1);
            Is("-","closed, then out of memory",Play+Closed+"memory allocation of 4876507040 bytes failed\n",FastFail,new CrashEvent { Module="larp.exe",Code=0xC0000409 });
            Is("-","closed, then the card lost",Play+Closed+Lost("0x887A0006"),Removed); Is("-","closed, then a fault",Play+Closed+Fault,-1073741819);
            foreach(string why in new[]{ "its window was asked to close","the layer's own window was closed" }) Is("-",why,Play+Info("02:21:00","larp_hle::modules::lifecycle","title: constraining then suspending ("+why+")"),3);
            Is("-","closed before a picture",Begin+Closed,0);
            Is("-","benchmark over",Play+Info("02:21:00","larp_hle::modules::lifecycle","title: constraining then suspending (the benchmark is over)"),1);
            Is("-","preload",Begin+Info("02:21:00","larp_gpu::pipeline::make","pipelines: preload done, leaving"+Field("made","4")),0);
            Is("-","code 0 while playing",Play,0); Is("-","the game's own exit with 0",Play+Info("02:21:00","larp_hle::modules::kernel","title: exits"+Field("code","0")+Field("from","x")),0);
            Is("-","told to end, but slow",Play+Info("02:21:00","larp_hle::modules::kernel","title: exits"+Field("code","0"))+"process exit: ending other threads\n",1);
            Is("-","memory lines and a good end",Play+Info("02:20:59","larp_gpu::host","no upload buffer (0x8007000E) (os error 1455)"," WARN")+Closed,0);
            Is("-","a panic on another thread and a good end",Play+"larp: panic on thread \"x\": panicked at a.rs:1:2\n",0);
            Is("-","a fault that was handled",Play+Fault.Replace("unhandled","first-chance"),0);
            Is("-","restarted from the menu",Play+"settings       menu: restarting\n",0); Is("-","restarted, then closed",Play+"settings       menu: restarting\n"+Play+Closed,0);
            Is("-","relaunched by the game",Play+Closed+Info("02:21:01","larp_hle::modules::lifecycle","relaunch: started"+Field("pid","5")),0);
            Is("-","a log kept without ordinary lines",Head+"a\nb\n",1); Is("-","the same, code 0",Head,0); Is("-","no log, code 0","",0);
            // ---- the card
            Is("hung","hung",Play+Lost("0x887A0006"),Removed); Is("removed","removed",Play+Lost("0x887A0005"),Removed); Is("reset","reset",Play+Lost("0x887A0007"),Removed); Is("driver-error","driver error",Play+Lost("0x887A0020"),Removed);
            Is("layer","the layer, not the card",Play+"larp: host GPU failure: a list could not be closed\n",Removed); Is("layer","the line was lost",Play,Removed);
            Is("hung","lost, and closed after it",Play+Lost("0x887A0006")+Closed,Removed); Is("hung","lost after a restart",Play+"settings       menu: restarting\n"+Play+Lost("0x887A0006"),0);
            Is("hung","relaunched after a close, then lost",Play+Closed+Info("02:21:01","larp_hle::modules::lifecycle","relaunch: started"+Field("pid","5"))+Play+Lost("0x887A0006"),0);
            string refused=Info("02:20:55","larp_gpu::host","host buffers: no upload buffer error=Not enough memory resources are available (0x8007000E)"," WARN"), next=Info("02:21:03","larp_gpu::host","device removal: waiting","ERROR");
            Is("card-memory","memory, then the card",Play+refused+next+Lost("0x887A0005"),Removed);
            Is("removed","memory long before the card",Play+refused+Info("02:41:03","larp_gpu::host","device removal: waiting","ERROR")+Lost("0x887A0005"),Removed);
            string crumbs=Lost("0x887A0006").Replace("no breadcrumbs","breadcrumbs "+String.Join(" ",Enumerable.Repeat("[mesh 674e860f9713b8ce]",9000))); Require(crumbs.Length>200000,"the long line is short"); Is("hung","a line of 200,000 characters",Play+crumbs,Removed);
            Require(CrashScan.Text(Play+crumbs).Block.All(l=>l.Length<1000 && l.Contains("0x887A0006")),"the long line is kept whole");
            Is("no-rt","no ray tracing",Begin+Info("02:15:13","larp_gpu::host","host device: unsupported GPU: it reports no DirectX ray tracing (DXR tier 0), and larp needs DXR","ERROR"),78); Is("unsupported","unsupported, the line was lost",Begin,78);
            Is("check","lost in the check",Begin+Info("02:15:13","larp_gpu::host","host device: lost during the native 16-bit shader check (0x887A0005); try again","ERROR"),78);
            // ---- memory
            Is("memory","a refused allocation",Play+"memory allocation of 4876507040 bytes failed\n",FastFail);
            Is("ended","the page file, and an end from outside",Play+Info("02:20:59","larp_gpu::pager","streamed memory: refused error=\"The paging file is too small for this operation to complete. (os error 1455)\"","ERROR"),1);
            // ---- faults
            Is("crash","in the game",Play+Fault,-1073741819); Is("crash","in the middle of the log",Play+Fault+String.Concat(Enumerable.Repeat(Info("02:25:00","larp_gpu::host","ordinary"),300)),3);
            Is("liveleek","in Liveleek",Play+At("larp.exe+0x36051b"),-1073741819); Is("driver","in the driver",Play+At("nvwgf2umx.dll+0xfd8ab9"),-1073741819); Is("file","in a mod",Play+At("Trainer.asi+0x12"),-1073741819);
            Is("crash","in Windows",Play+At("ntdll.dll+0x12"),-1073741819); Is("crash","nowhere",Play+At("0x0","c0000005","(execute 0x0: nothing mapped there)"),-1073741819);
            Is("assert","the game's own check",Play+At("larp-image-b99f876b74d4a77f.dll+0x3e42a8d","80000003","")+At("larp-image-b99f876b74d4a77f.dll+0x3e42a8d","80000003",""),-2147483645);
            Is("watchdog","30 seconds",Play+At("larp-image-b99f876b74d4a77f.dll+0x23cf683","c0000005","(write 0x0: nothing mapped there)"),-1073741819);
            Is("crash","that place in another build",Play+At("larp-image-aaaaaaaaaaaaaaaa.dll+0x23cf683","c0000005","(write 0x0: nothing mapped there)"),-1073741819);
            Is("cpp","an uncaught error",Play+At("KERNELBASE.dll+0x12","e06d7363","(C++ std::runtime_error: no more thrown)"),-529697949); Is("crash","a code without a line",Play,-1073741819);
            Is("hung","two of them, the card first in weight",Play+Fault+Lost("0x887A0006"),Removed);
            // ---- Windows' own words
            Is("driver","the driver, without any line",Play,FastFail,new CrashEvent { Module="nvwgf2umx.dll",Code=0xC0000409 }); Is("safety","the same without an event",Play,FastFail);
            Is("frozen","hung",Play,1,new CrashEvent { Hang=true }); Is("frozen","hung, by its code",Play,unchecked((int)0xCFFFFFFF));
            // ---- the rest
            Is("stopped","it stopped itself",Play+Info("02:20:59","larp::mips","mips: the title's branch at 0x12 was reached, which is not transcribed; stopping","ERROR"),FastFail); Is("stopped","an import",Play+"larp: unimplemented import a.dll!b called\n",FastFail);
            Is("abort","code 3",Play,3); Is("abort","its line",Play+Info("02:20:59","larp_hle::modules::kernel","title: aborts"+Field("from","x"),"ERROR"),3);
            Is("panic","code 101",Play,101); Is("panic","its line",Play+"larp: panic on thread \"x\": panicked at a.rs:1:2\n",101);
            Is("start","an error at the start",Head+"Error: the game's folder is not there\n",1); Is("start","refused options",Head,2); Is("start","ended before a picture",Begin,1); Is("start","closed before a picture",Begin,0); Is("start","a missing file","",unchecked((int)0xC0000135));
            Is("ended","ended from outside",Play,1); Is("ended","ended by .NET",Play,-1); Is("own","the game's own exit",Play+Info("02:21:00","larp_hle::modules::kernel","title: exits"+Field("code","7")),7); Is("unknown","an unknown code",Play,12345);
            Is("ended","no log at all","",1);
            // ---- the launcher was gone: only with a sign of a crash
            Is("-","no sign",Play,null,null,true); Is("-","no sign, a bad code",Play,1,null,true); Is("-","panics of a broken pipe",Play,null,null,true,"larp: panic on thread \"x\": panicked at library/std/src/io/stdio.rs: failed printing to stderr: The pipe is being closed. (os error 232)\n");
            Is("crash","crashes.log",Play,null,null,true,Fault); Is("hung","crashes.log, the card",Play,null,null,true,Lost("0x887A0006")); Is("driver","an event",Play,null,new CrashEvent { Module="nvwgf2umx.dll",Code=0xC0000409 },true); Is("-","closed, and an old entry",Play+Closed,null,null,true,Fault);

            // ---- a code that was seen counts, though the launcher was gone (and 1, 101 and a closed console do not)
            foreach(var (code,kind) in new[]{ (unchecked((int)0xC0000005),"crash"),(FastFail,"safety"),(unchecked((int)0xC00000FD),"crash"),(unchecked((int)0x80000003),"assert"),(unchecked((int)0xE06D7363),"cpp"),(unchecked((int)0xCFFFFFFF),"frozen"),(3,"abort"),(1,"-"),(-1,"-"),(101,"-"),(0,"-"),(unchecked((int)0xC000013A),"-"),(0x40010004,"-") }) Is(kind,"launcher gone, code "+CrashJudge.Hex(code),Play,code,null,true);
            Is("-","launcher gone, closed, and a bad code",Play+Closed,-1073741819,null,true);
            Require(Verdict(Play,-1073741819,null,true).Told.Contains("launcher was not open") && Verdict(Play,-1073741819).Gap==null && Verdict(Play+Fault,-1073741819).Gap==null,"what a launcher that was gone cannot know");
            // ---- a restart: only Windows can tell of the second game when it left no line
            string menu=Play+"settings       menu: restarting\n", relaunch=Play+Closed+Info("02:21:01","larp_hle::modules::lifecycle","relaunch: started"+Field("pid","4242")+Field("args","[\"pid=7\"]"));
            var driver=new CrashEvent { Module="nvwgf2umx.dll",Code=0xC0000409 };
            foreach(string again in new[]{ menu,relaunch,relaunch+Play }) { Is("driver","restarted, then the driver",again,0,driver); Is("frozen","restarted, then hung",again,0,new CrashEvent { Hang=true }); Is("-","restarted, and no sign",again,0); Is("-","restarted, closed, and an event",again+Closed,0,driver); Require(CrashJudge.WantsEvent(new CrashCase { Code=0,Log=CrashScan.Text(again) }) && !CrashJudge.WantsEvent(new CrashCase { Code=0,Log=CrashScan.Text(again+Closed) }),"Windows is not asked after a restart"); }
            var second=CrashScan.Text(relaunch); Require(second.RestartPid==4242 && second.RestartAt?.ToString("HH:mm:ss")=="02:21:01" && CrashScan.Text(menu).RestartPid==null && CrashScan.Text(menu).RestartAt?.ToString("HH:mm:ss")=="02:20:05" && CrashScan.Text(relaunch+"settings       menu: restarting\n").RestartPid==null,"where the second game is found");
            // ---- DLSS's files come with Liveleek; _nvngx.dll and nvngx.dll come with the driver
            foreach(var (file,kind,advice) in new[]{ ("nvngx_dlss.dll","dlss","another upscaler"),("nvngx_dlssd.dll","dlss","Ray Reconstruction off"),("nvngx_dlssg.dll","dlss","frame generation off"),("sl.dlss_g.dll","dlss","frame generation off"),("sl.common.dll","dlss","frame generation off"),("_nvngx.dll","driver","driver"),("nvngx.dll","driver","driver"),("nvwgf2umx.dll","driver","driver"),("nvlddmkm.sys","driver","driver") }) {
                Is(kind,file,Play+At(file+"+0x12"),-1073741819); Is(kind,file+" by an event",Play,FastFail,new CrashEvent { Module=file,Code=0xC0000409 });
                foreach(var v in new[]{ Verdict(Play+At(file+"+0x12"),-1073741819,mods:true),Verdict(Play,FastFail,new CrashEvent { Module=file,Code=0xC0000409 },mods:true) }) { string all=v.What+v.Told+String.Join(" ",v.Advice); Require(all.Contains(file) && all.Contains(advice) && all.Contains("driver")==(kind=="driver") && !all.Contains("mod"),"what is said of "+file+": "+all); }
            }
            // ---- a card without ray tracing, and one without mesh shaders
            string RtOff="host device: unsupported GPU: it reports no DirectX ray tracing (DXR tier 0), and larp needs DXR (tier 1.1 for full lighting)", mesh="host device: unsupported GPU: it does not support SM 6.6 mesh shaders, which translated pipelines require";
            var rt=Verdict(Begin+Info("02:15:13","larp_gpu::host",RtOff,"ERROR"),78); Require(rt.Advice[0].Contains("switch Ray tracing off") && rt.Advice[0].Contains("may then stand still or crash") && !(rt.What+rt.Reason).Contains("cannot run"),"a card without ray tracing: "+rt.What+rt.Reason);
            var old=Verdict(Begin+Info("02:15:13","larp_gpu::host",mesh,"ERROR"),78); Require(old.Kind=="unsupported" && old.What.Contains("cannot run it") && old.Reason.Contains("mesh shaders") && !old.Advice.Any(a=>a.Contains("Ray tracing")),"a card without mesh shaders");
            Require(!Verdict(Begin,78).What.Contains("cannot run"),"a check whose line was lost");
            // ---- refused memory is told, and does not outweigh what is known better
            string full=Play+Info("02:20:59","larp_gpu::pager","streamed memory: refused error=\"The paging file is too small (os error 1455)\"","ERROR");
            Is("driver","refused memory and the driver",full,FastFail,driver); Is("abort","refused memory and code 3",full,3); Is("ended","refused memory and code 1",full,1); Is("unknown","refused memory and an unknown code",full,12345); Is("memory","a memory code",full,unchecked((int)0xC0000017)); Is("memory","a failed allocation",full+"memory allocation of 4876507040 bytes failed\n",FastFail);
            foreach(var v in new[]{ Verdict(full,FastFail,driver),Verdict(full,3),Verdict(full,1),Verdict(full,12345) }) Require(v.Known && v.Reason.EndsWith("Whether that ended it is not known.") && !v.What.Contains("memory") && v.Advice.Count<=2 && v.Advice.Last().Contains("page file"),"refused memory: "+v.What+" "+v.Reason);
            Require(Verdict(full,FastFail,driver).Advice[0].Contains("driver") && Verdict(full,FastFail,driver).Reason.Contains("nvwgf2umx.dll") && !Verdict(full,-1073741819,null,true).Told.Contains("refused"),"refused memory hides the driver, or is told of an end nobody saw");
            // ---- LARP_LOG that hides the close: memory that fails is no crash for certain, the rest says so
            foreach(string few in new[]{ Head,Play }) Require(Verdict(few+"memory allocation of 4876507040 bytes failed\n",FastFail,quiet:true)==null && Verdict(few,1,quiet:true)==null && Verdict(few+Fault,-1073741819,quiet:true).Told.Contains("LARP_LOG") && Verdict(few+Lost("0x887A0006"),Removed,quiet:true).Kind=="hung","a log without ordinary lines");
            Is("memory","the same at the usual log level",Head+"memory allocation of 4876507040 bytes failed\n",FastFail);

            // The advice fits: nothing about mods when they are off, nor Diagnostic mode when it is on.
            string Advice(CrashVerdict v)=>String.Join(" ",v.Advice);
            Require(Advice(Verdict(Play+Fault,3,mods:true)).Contains("Mods") && !Advice(Verdict(Play+Fault,3)).Contains("Mods"),"advice on mods"); Require(Advice(Verdict(Play+Lost("0x887A0006"),Removed)).Contains("Diagnostic mode") && !Advice(Verdict(Play+Lost("0x887A0006"),Removed,diagnostic:true)).Contains("Diagnostic"),"advice on Diagnostic mode");
            Require(CrashJudge.WantsEvent(new CrashCase { Code=FastFail,Log=CrashScan.Text(Play) }) && !CrashJudge.WantsEvent(new CrashCase { Code=0,Log=CrashScan.Text(Play) }) && !CrashJudge.WantsEvent(new CrashCase { Code=Removed,Log=CrashScan.Text(Play+Lost("0x887A0006")) }) && !CrashJudge.WantsEvent(new CrashCase { Code=1,Log=CrashScan.Text(Play+Closed) }),"when Windows is asked");
            Require(CrashJudge.Hex(Removed)=="0x887A0005" && CrashJudge.Hex(78)=="78" && CrashJudge.Hex(-1)=="0xFFFFFFFF","codes in words");

            // Windows' event, by its fields: the number as a number or as text, another program, another process.
            CrashAsk One(int process)=>new CrashAsk { Process=process };
            object[] Crash(object pid,string app="larp.exe",string module="nvwgf2umx.dll")=>new object[]{ app,"1.0","5f","" + module,"32.0","5f","c0000409","0000000000fd8ab9",pid,"0x1","C:\\Users\\Jane\\larp.exe","C:\\x" };
            Require(CrashPc.Read(1000,"Application Error",Crash(4660u),One(4660))?.Module=="nvwgf2umx.dll" && CrashPc.Read(1000,"Application Error",Crash("0x1234"),One(4660))?.Code==0xC0000409 && CrashPc.Read(1000,"Application Error",Crash(4660u,"larp-compat.exe"),One(4660))!=null,"an event is not read");
            Require(CrashPc.Read(1000,"Application Error",Crash(4661u),One(4660))==null && CrashPc.Read(1000,"Application Error",Crash(4660u,"other.exe"),One(4660))==null && CrashPc.Read(1000,"Else",Crash(4660u),One(4660))==null && CrashPc.Read(1000,"Application Error",new object[]{ "larp.exe" },One(4660))==null && CrashPc.Read(1000,"Application Error",Crash(4660u,"larp.exe","C:\\Users\\Jane Doe\\a b.dll"),One(4660)).Module==null,"an event that is not this game's");
            Require(CrashPc.Read(1002,"Application Hang",new object[]{ "larp.exe","1.0","1234","x" },One(4660))?.Hang==true,"a hang is not read");
            // Without a number: a run from this folder, but not the first one, and no other program.
            var any=new CrashAsk { Not=70, Folder="C:\\Users\\Jane" };
            Require(CrashPc.Read(1000,"Application Error",Crash(71),any)?.Module=="nvwgf2umx.dll" && CrashPc.Read(1000,"Application Error",Crash(70),any)==null && CrashPc.Read(1000,"Application Error",Crash(71,"other.exe"),any)==null && CrashPc.Read(1000,"Application Error",Crash(71),new CrashAsk { Not=70, Folder="C:\\Users\\Jan" })==null && CrashPc.Read(1000,"Application Error",Crash(71),new CrashAsk { Not=70 })==null,"the second game's event");
            Require(CrashPc.Read(1002,"Application Hang",new object[]{ "larp.exe","1.0","47","x","0","c:\\users\\jane\\larp.exe" },any)?.Hang==true && CrashPc.Read(1002,"Application Hang",new object[]{ "larp.exe","1.0","47" },any)==null,"the second game's hang");
        }

        // ---- privacy ---------------------------------------------------------------------------

        static void Privacy() {
            var clean=new CrashCleaner(new[]{ "Jane Doe","janed","DESKTOP-7Q2ABC","Лусия","Night Shift","Lou_42","game" });
            // Every secret is a word that must not come through. All that do are told at once.
            var through=new List<string>();
            foreach(var (text,secret) in new (string,string)[] {
                (@"folder=F:\GTA 6\Zanzibar\Liveleek\mods size=43","Zanzibar"), (@"C:\Users\Zanzibar\file.txt: access denied","Zanzibar"), (@"C:/Users/Zanzi, Bar (work)/x/y","Bar"), (@"C:\Users\O'Zanzibar\x","Zanzibar"),
                (@"{""path"":""C:\\Users\\Zanzibar\\file""}","Zanzibar"), (@"\\zanzibar\share\film","zanzibar"), (@"//zanzibar/share/film","zanzibar"), (@"\\?\C:\Users\Zanzibar\x","Zanzibar"), (@"\Device\HarddiskVolume3\Users\Zanzibar","Zanzibar"),
                ("/home/zanzibar/x","zanzibar"), ("/Users/zanzibar","zanzibar"), (@"~/zanzibar/x","zanzibar"), (@"%USERPROFILE%\zanzibar","zanzibar"), (@"data\7952987A\saves\Zanzibar\slot","Zanzibar"), ("saves/Zanzibar/slot","Zanzibar"), ("file:///C:/Users/Zanzibar%20Lee/x","Lee"), ("C%3A%5CUsers%5CZanzibar%5Cx","Zanzibar"), ("C%253A%255CUsers%255CZanzibar","Zanzibar"),
                (@"C:\Пользователи\Занзибар\x","Занзибар"), ("C:\\Us\u200Bers\\Zanzibar\\x","Zanzibar"), ("C:\\Users\\Zan\x1b[31mzibar","zibar"),
                ("by Jane Doe today","Jane"), ("by JANE DOE.","JANE"), ("user_janed_x".Replace("user_","at "),"janed"), ("host DESKTOP-7Q2ABC up","7Q2ABC"), ("desktop-7q2abc.local","7q2abc"), ("имя ЛУСИЯ тут","ЛУСИЯ"), ("loaded Night Shift","Night"), ("hello Lou_42!","Lou_42"), ("Ja\u202Ene Doe","Doe"),
                ("gamertag=Zanzibar Seven size=4","Seven"), ("\"gamertag\": \"Zanzibar\"","Zanzibar"), ("xuid=2533274812345678","2533"), ("account 2533274812345678 in","2533"), ("save_name='Zanzibar'","Zanzibar"), ("Player name: Zanzibar","Zanzibar"),
                ("mail zanzi.bar@example.com now","example"), ("peer 192.168.1.44:3074 left","192.168"), ("peer 8.8.8.8, gone","8.8.8"), ("peer fe80::1ff:fe23:4567:890a%eth0","4567"), ("[2001:db8::7334]:80","7334"), ("2001:0db8:85a3:0000:0000:8a2e:0370:7334","8a2e"), ("::ffff:10.0.0.7","10.0"), ("mac 00-1B-44-11-3A-B7","3A"), ("mac 00:1b:44:11:3a:b7","3a"),
                ("URL: https://submit.backtrace.io/paradise/40d97e6d/minidump","paradise"), ("see www.zanzibar.example/x","zanzibar"), ("https://user:pw@zanzibar.example","zanzibar"), ("serial number: PF2ABCDE","PF2"), ("serial=PF2ABCDE","PF2"), ("GPU-5b2f9a10-1111-2222-3333-444455556666","5b2f"),
                ("Authorization: Bearer abcdef123456","abcdef"), ("sent bearer abc.def-ghi123","ghi"), ("token=ghp_16C7e42F292c6912E7710c838347Ae178B4a","16C7"), ("got ghp_16C7e42F292c6912E7710c838347Ae178B4a","16C7"), ("github_pat_11ABCDEFG0123456789abc","11ABC"), ("sk-proj-abcdefgh12345","abcdefgh"), ("AKIAIOSFODNN7EXAMPLE","IOSF"), ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.abc","hbG"), ("password = hunter2 x","hunter2"), ("api_key: hunter2","hunter2"), ("PWD=\"hunter2 and more\"","more"),
                ("{3F2504E0-4F89-41D3-9A0C-0305E82C3301}","4F89"), ("3f2504e04f8941d39a0c0305e82c3301","4f89"), ("S-1-5-21-3623811015-3361044348-30300820-1013","3623811015"), ("key 40d97e6dbe025ce8f3d1c0f146a90f6d7878fae3d7c57d20f10b5f9af6985ced","40d97e"), ("blob QWxhZGRpbjpvcGVuIHNlc2FtZQ1234567890abcdEFGH==","QWxh") }) {
                string line=clean.Line(text,300), words=clean.Words(text,300);
                if(line.Contains(secret,StringComparison.OrdinalIgnoreCase) || words.Contains(secret,StringComparison.OrdinalIgnoreCase)) through.Add("\""+secret+"\": "+line+" / "+words);
                Require(clean.Clean(line).Length<=line.Length+20,"cleaning twice: "+line);
            }
            // The same names joined to other letters, with the accent apart, without a sign, in other
            // paths. Short names only where they are a word.
            var joined=new CrashCleaner(new[]{ "janed","Jane Doe","Ren\u00e9e Zed","Ann","Will" });
            foreach(var (text,secret) in new (string,string)[] {
                ("by janed42 now","janed"), ("by janedPC now","janed"), ("by xjanedx now","janed"), ("by JaneDoe now","Doe"), ("by jane_doe.","doe"), ("by Jane-Doe7","Doe"), ("by Rene\u0301e Zed","Zed"), ("by REN\u00c9EZED","ZED"), ("by Ann now","Ann"), ("by ann77 now","ann"), ("by AnnPC","Ann"),
                ("password hunter2","hunter2"), ("the password is hunter2","hunter2"), ("token abcdefgh12345","abcdefgh"), ("api key hunter2","hunter2"), ("gamertag Zanzibar","Zanzibar"), ("gamertag Zanzibar Seven, ready","Seven"), ("user name Zanzibar size=4","Zanzibar"), ("serial number PF2ABCDE","PF2"),
                ("/c/Users/Zanzibar/x","Zanzibar"), ("../Zanzibar/x","Zanzibar"), ("./Zanzibar/x y","Zanzibar"), ("cache/Zanzibar/x","Zanzibar"), ("cache/Zanzi Bar/x","Bar"), ("cache/zanzibar/x","zanzibar"), ("/srv/zanzibar/x","zanzibar"), ("stuff/Zanzibar/x","Zanzibar"), ("(stuff/a/ZANZIBAR)","ZANZIBAR"), ("stuff/a/\u0417\u0430\u043d\u0437","\u0437\u0430\u043d\u0437"),
                ("ip192.168.1.44","192.168"), ("192.168.1.44_x","192.168"), ("ip192.168.1.44:3074_x","168.1") }) {
                string line=joined.Line(text,300), words=joined.Words(text,300);
                if(line.Contains(secret,StringComparison.OrdinalIgnoreCase) || words.Contains(secret,StringComparison.OrdinalIgnoreCase)) through.Add("\""+secret+"\": "+line+" / "+words);
            }
            Require(through.Count==0,"came through: "+String.Join(Environment.NewLine,through));
            // What a helper needs stays as it is.
            foreach(string text in new[]{ "larp: unhandled exception 0xc0000005 at larp-image-b99f876b74d4a77f.dll+0x577d579 (read 0x13: nothing mapped there)","  #7  ntdll.dll+0x874b0","02:15:12 WARN larp_gpu::host: compute ac0a990d1e4100f9 is late (0x8007000E) size=33554432",
                "21.7 fps, 46.1 ms/frame (5.1 ms preparing: copies 0.0 ms 0.3 MB), the card about 100% busy","card memory: 8916 MB of 10483 MB","The paging file is too small for this operation to complete. (os error 1455)","the game at 12:55:13, driver 32.0.15.9597","The GPU will not respond to more commands. Invalid state","the channel changed; an Annex, 3 planned","dispatch 0/0/0 of 160/0/8, BC1/BC7/R8, runs/mean/most 1/2/3","panicked at crates/larp-gpu/src/host.rs:12:3: no","panicked at library/std/src/io/stdio.rs:1165:9:","runtime v1.2.3.32 and 1.3.58","45% of 21.7 ms/frame, on/off" })
                foreach(var cleaner in new[]{ clean,joined }) Require(cleaner.Line(text,300)==text,"a useful line was changed: "+cleaner.Line(text,300));
            Require(clean.Line(@"loaded C:\Users\Zanzibar\mods\Trainer.asi",300)=="loaded Trainer.asi","a program file's name went with its folder");
            Require(!clean.Line("```\n# x",50).Contains('`') && clean.Words("@everyone [x](y) <img> # **b**",80)=="everyone x(y) img b","marks in the text: "+clean.Words("@everyone [x](y) <img> # **b**",80));
            var slow=Stopwatch.StartNew(); clean.Clean(new string('a',2000)+"\\"+new string(':',2000)+new string('.',2000)+new string('1',2000)); Require(slow.ElapsedMilliseconds<30000,"cleaning takes too long");

            // The settings: only what differs, no folder, no name, no value that could be one.
            var profile=new Profile { Upscaler="dlss", RayTracing=false, Data=@"D:\Zanzibar\data", Logs=@"E:\Zanzibar", Monitor=@"\\.\DISPLAY2", Resolution=@"C:\Zanzibar" };
            profile.Advanced[Launcher.NameKey]="Zanzibar"; profile.Advanced["LARP_ANISO"]="8"; profile.Advanced["LARP_CACHE_X"]=@"C:\Zanzibar"; profile.Advanced["LARP_ZEBRA"]="Zanzibar"; profile.Advanced["LARP_SDL_PATH"]="Zanzibar"; profile.Advanced["LARP_HOST_NAME"]="JaneTheGreat.exe"; profile.Advanced["LARP_LOG_FILE"]="Zanzibar"; profile.Advanced["LARP_MODE"]="Fast"; profile.Advanced["LARP_LOG"]="warn"; profile.DataBeforeUse=@"D:\Zanzibar";
            string changed=String.Join("|",Launcher.CrashSettings(profile,new[]{ ("LARP_ANISO","2, 4, 8"),("LARP_CACHE_X","<folder>"),("LARP_SDL_PATH","Folder containing SDL3.dll"),("LARP_HOST_NAME","<file name> (e.g. host.exe)"),("LARP_LOG_FILE",""),("LARP_MODE","slow, fast"),("LARP_LOG","<filter> (e.g. larp_loader=trace,info)"),(Launcher.NameKey,"up to 15 characters") }.Select(f=>new Field { Key=f.Item1, Values=f.Item2 })));
            Require(changed=="Ray tracing: off|Output resolution: another value|Upscaler: dlss|Display: another one|LARP_ANISO=8|LARP_CACHE_X is set|LARP_HOST_NAME is set|LARP_LOG=warn|LARP_LOG_FILE is set|LARP_MODE=Fast|LARP_SDL_PATH is set|LARP_ZEBRA (not in the catalog)","the settings: "+changed);
            Require(Launcher.CrashSettings(new Profile(),new Field[0]).Count==0,"a new profile has changed settings");
            Require(CrashPc.DriverName("32.0.15.9597","NVIDIA GeForce RTX 5070")=="595.97 (32.0.15.9597)" && CrashPc.DriverName("32.0.21025.1024","AMD Radeon RX 9070")=="32.0.21025.1024" && CrashPc.DriverName(@"C:\x","NVIDIA")==null && CrashPc.DriverName(null,"NVIDIA")==null,"the driver's version");
            Require(CrashPc.Duration(TimeSpan.TicksPerSecond*12)=="12 s" && CrashPc.Duration(TimeSpan.TicksPerSecond*125)=="2 min 5 s" && CrashPc.Duration(TimeSpan.TicksPerMinute*61)=="1 h 1 min" && CrashPc.Duration(-5)=="0 s","how long it ran");
        }

        // ---- the texts -------------------------------------------------------------------------

        internal static CrashFacts Facts() {
            return new CrashFacts { Version="1.3.58.ribbit", Card="NVIDIA GeForce RTX 5070, 11943 MB, driver 595.97 (32.0.15.9597)", Processor="AMD Ryzen 7 7800X3D 8-Core Processor", Ram="64 GB", Windows="Windows 11 25H2, build 26200", Ran="16 min 20 s", Build=CrashScan.GameBuild, File="crash-report-20261222-024100.txt",
                ModsOn=true, Mods=new List<string>{ "Sample trainer","Sample radio pack" }, Settings=new List<string>{ "Upscaler: dlss","Frame generation: 4x","Resolution: 3440x1440","LARP_ANISO=8" } };
        }
        static void Forms() {
            var clean=new CrashCleaner(new[]{ "Jane Doe" });
            foreach(string log in new[]{ Play+Lost("0x887A0006"),Play+Fault,Play+Fault+Lost("0x887A0005"),Begin,"" }) foreach(bool much in new[]{ false,true }) {
                var facts=Facts();
                if(much) { facts.Card=new string('c',300); facts.Processor=new string('p',300); facts.Version=new string('v',300); facts.Mods=Enumerable.Range(0,200).Select(i=>"A mod with a long name "+i).ToList(); facts.Settings=Enumerable.Range(0,300).Select(i=>"LARP_SOMETHING_"+i+"=1").ToList(); }
                var run=new CrashCase { Code=Removed, Log=CrashScan.Text((much ? String.Concat(Enumerable.Range(0,900).Select(i=>Info("02:18:00","larp_gpu::m"+(char)('a'+i%26)+(char)('a'+i/26%26),new string((char)('a'+i%26),500)," WARN"))) : "")+log), ModsOn=true };
                var v=CrashJudge.Judge(run); string full=CrashText.Full(run,v,facts,clean), brief=CrashText.Short(run,v,facts,clean,CrashLinks.FluxerLimit);
                Require(full.Length<20000 && full.Split("```text\n")[1].Split("\n```")[0].Split('\n') is var lines && lines.Length<=40 && lines.All(l=>l.Length<=300),"the full report's length: "+full.Length);
                Require(brief.Length<=CrashLinks.FluxerLimit-200,"the short report's length: "+brief.Length);
                foreach(string text in new[]{ full,brief }) {
                    Require(Regex.Matches(text,"```").Count%2==0 && text.Contains(CrashText.Where+" "+CrashText.FillIn) && text.Contains(CrashText.Again+" "+CrashText.FillIn) && text.Contains("0x887A0005") && !text.Contains("Jane") && !text.Contains('\r'),"a form: "+text);
                    foreach(string part in much ? new[]{ "more" } : new[]{ "What happened","Likely reason","RTX 5070","595.97","Ryzen","64 GB","Windows 11","Upscaler: dlss","Sample trainer","16 min","1.3.58.ribbit" }) Require(text.Contains(part),"a form lacks "+part+": "+text);
                }
                if(log.Contains("GPU failure")) Require(full.Contains("device removed") && brief.Contains("host GPU failure"),"the crash's own line is not in a form: "+brief);
                if(log==Play+Fault) Require(brief.Contains("+0x577d579") && full.Contains("#2  ntdll.dll") && !full.Contains("rax") && (much || full.Contains("(x2) 02:20:02 WARN") && full.Contains("21.7 fps") && full.Contains("8916 MB")),"the small log: "+full);
            }
            // What the reason rests on is shown, however much was written after it.
            var refused=new CrashCase { Code=Removed, Log=CrashScan.Text(Play+Info("02:20:55","larp_gpu::host","no upload buffer (0x8007000E)"," WARN")+String.Concat(Enumerable.Range(0,30).Select(i=>Info("02:20:56","larp_gpu::m"+(char)('a'+i),"another line","ERROR")))+Lost("0x887A0005")) };
            var why=CrashJudge.Judge(refused); Require(why.Kind=="card-memory" && CrashText.Full(refused,why,Facts(),clean).Contains("no upload buffer (0x8007000E)") && CrashText.Short(refused,why,Facts(),clean,CrashLinks.FluxerLimit).Contains("no upload buffer (0x8007000E)"),"the refused memory is not in the report");
            // The game's own lines hold its maker's upload address and are never taken.
            string uploads=Info("02:20:59","title","BacktraceBreakpad:c:\\code\\http_upload.cc:291:URL: https://submit.backtrace.io/paradise/40d97e/minidump","ERROR")+Info("02:20:59","title","hello from Jane","ERROR");
            var told=new CrashCase { Code=3, Log=CrashScan.Text(Play+uploads+Fault) }; string report=CrashText.Full(told,CrashJudge.Judge(told),Facts(),new CrashCleaner());
            Require(!report.Contains("Backtrace") && !report.Contains("hello") && !report.Contains("minidump"),"the game's own lines are in the report");
            foreach(string link in new[]{ CrashLinks.Issue,CrashLinks.Fluxer }) Require(link.StartsWith("https://") && link.Length<120,"a link");
            Require(CrashLinks.Issue.Contains("?template=crash_report.yml&title="),"the link does not open the crash form");
        }

        // ---- files -----------------------------------------------------------------------------

        static void Files(string scratch) {
            string folder=Path.Combine(scratch,"crash-"+Guid.NewGuid().ToString("N")), file=Path.Combine(folder,"a.log"); Directory.CreateDirectory(folder);
            long head=CrashScan.HeadBytes, tail=CrashScan.TailBytes;
            try {
                Require(CrashScan.Read(file).Problem=="The log is not there." && CrashScan.Read("").Problem!=null && CrashScan.Read("a\0b").Problem!=null && CrashScan.Read(folder).Problem!=null,"a log that is missing");
                File.WriteAllText(file,""); Require(CrashScan.Read(file).Problem=="The log is empty.","an empty log");
                File.WriteAllText(file,Play+Lost("0x887A0006"));
                using(new FileStream(file,FileMode.Open,FileAccess.ReadWrite,FileShare.None)) { var s=CrashScan.Read(file); Require(s.Problem=="The log could not be read." && CrashJudge.Judge(new CrashCase { Code=Removed, Log=s })?.Kind=="layer" && CrashJudge.Judge(new CrashCase { Code=0, Log=s })==null,"a locked log"); }
                using(new FileStream(file,FileMode.Open,FileAccess.Write,FileShare.ReadWrite)) Require(CrashScan.Read(file).Gpu,"a log another program writes to");
                // Cut inside a character, zeros after a power cut, bytes that are no text.
                var bytes=Encoding.UTF8.GetBytes(Play+"Mod é"); File.WriteAllBytes(file,bytes.Take(bytes.Length-1).ToArray()); Require(CrashScan.Read(file).Picture,"a log cut inside a character");
                File.WriteAllBytes(file,Encoding.UTF8.GetBytes(Play+Fault).Concat(new byte[5000]).Concat(Enumerable.Range(0,5000).Select(i=>(byte)(i*7))).ToArray()); var torn=CrashScan.Read(file); Require(torn.Exception==0xC0000005 && torn.Block.Count==4,"a damaged log");
                // Longer than anything the launcher writes: the start and the end count.
                CrashScan.HeadBytes=4096; CrashScan.TailBytes=8192; File.WriteAllText(file,Play+String.Concat(Enumerable.Repeat("nothing in this line\n",9000))+Lost("0x887A0006"));
                var huge=CrashScan.Read(file); Require(huge.Adapter=="NVIDIA GeForce RTX 5070" && huge.Vram=="11943" && huge.Build==CrashScan.GameBuild && huge.Gpu && huge.Problem!=null && huge.Lines<1000,"a huge log"); CrashScan.HeadBytes=head; CrashScan.TailBytes=tail;
                Require(CrashScan.Text(new string('x',3000000)+"\n"+Lost("0x887A0006")).Gpu,"a line of three million characters");
                Require(CrashScan.Text(Play.Replace("\n","\r\n")).Picture && CrashScan.Text("\uFEFF"+Play.Replace("\x1b[2m","").Replace("\x1b[0m","").Replace("\x1b[32m","").Replace("\x1b[3m","")).Adapter=="NVIDIA GeForce RTX 5070" && CrashScan.Text(Play).Mods.Single()=="Trainer.asi","a log without colours, or with Windows' line ends");

                // crashes.log is never emptied: another day, another process, the same number again.
                var start=new DateTime(2026,12,22,2,15,0,DateTimeKind.Utc); long at=new DateTimeOffset(start).ToUnixTimeSeconds();
                File.WriteAllText(file,"unix time "+(at-90000)+", process 77\n"+Lost("0x887A0007")+"\nunix time "+(at+60)+", process 78\n"+Lost("0x887A0005")+"\nunix time "+(at+70)+", process 77\n"+Fault+"\nunix time "+(at+71)+", process 77\nlarp: memory dump written: C:\\x (240 MB)\n\n");
                string mine=CrashScan.Entries(file,77,start); Require(mine!=null && mine.Contains("+0x577d579") && mine.Contains("dump") && !mine.Contains("GPU failure"),"the entries of this run: "+mine);
                Require(CrashScan.Entries(file,79,start)==null && CrashScan.Entries(file,77,start.AddDays(1))==null && CrashScan.Entries(file,null,start).Contains("0x887A0005") && CrashScan.Entries(file+"x",77,start)==null,"entries that are not this run's");
            } finally { CrashScan.HeadBytes=head; CrashScan.TailBytes=tail; Directory.Delete(folder,true); }
        }
        internal static void Texts(string scratch) { Endings(); Privacy(); Forms(); Files(scratch); }

        // ---- in the launcher -------------------------------------------------------------------

        internal static void Window(string scratch) {
            string root=Path.Combine(scratch,"crashes-"+Guid.NewGuid().ToString("N"));
            var clipboard=Launcher.CrashClipboard; var open=Launcher.CrashOpen; var events=Launcher.CrashEvents; var program=Launcher.BenchmarkProgram; var children=new List<Process>();
            try {
                string held=null, opened=null; bool busy=false;
                Launcher.CrashClipboard=text=>{ if(busy) throw new ExternalException("held"); held=text; }; Launcher.CrashOpen=target=>opened=target;
                var install=new Install(Path.Combine(root,"Liveleek")); Directory.CreateDirectory(install.Shaders); File.WriteAllText(install.Runtime,"inert"); File.WriteAllText(Path.Combine(install.Shaders,"t.dxil"),"inert");
                var profile=new Profile { Game=Path.Combine(root,"game"), Upscaler="fsr" }; profile.Advanced[Launcher.NameKey]="Zanzibar";
                Directory.CreateDirectory(profile.Game); File.WriteAllText(install.GameExe(profile),"inert"); File.WriteAllText(Path.Combine(profile.Game,"MicrosoftGame.config"),"<Game><TitleId>"+SaveSearch.Title+"</TitleId></Game>"); install.Save(profile);
                string logs=install.Logs(profile), sample=Path.Combine(root,"sample.log"), system=Environment.GetFolderPath(Environment.SpecialFolder.System); Directory.CreateDirectory(logs);
                ProcessStartInfo Program(string log,int code) { File.WriteAllText(sample,log,new UTF8Encoding(false)); return Quiet("cmd.exe","/d /c type \""+sample+"\" & exit "+code); }
                ProcessStartInfo Quiet(string name,string arguments)=>new ProcessStartInfo(Path.Combine(system,name),arguments) { UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true, RedirectStandardError=true };
                bool Session()=>File.Exists(CrashSession.FileFor(install));
                JsonElement Ask(Launcher host,object request)=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                JsonElement Report(Launcher host)=>Ask(host,new { kind="poll" }).GetProperty("crash");
                bool Until(Func<bool> seen,int patience=15000) { for(long end=Environment.TickCount64+patience;Environment.TickCount64<end;Thread.Sleep(10)) { Application.DoEvents(); if(seen()) return true; } return seen(); }

                var pushed=new List<string>();
                using(var host=new Launcher(install,profile,null,true)) {
                    host.StartWeb(new UiState { Tour=UiState.TourNow },false,pushed.Add);
                    Require(Report(host).ValueKind==JsonValueKind.Null,"a report without a run");
                    // Good ends: silent, and nothing left to be offered later.
                    foreach(var (log,code) in new[]{ (Play+Closed,0),(Play+Closed,1),(Play,0) }) {
                        host.CrashTry(Program(log,code)); Require(Session(),"the run is not noted"); Require(Until(()=>!Session()) && !Until(()=>host.Crash!=null,150),"a good end is shown as a crash: "+host.Crash?.What);
                    }
                    Require(!Directory.EnumerateFiles(logs,"crash-report-*").Any(),"a good end left a report");
                    string last=Directory.EnumerateFiles(logs,"liveleek-*.log").OrderBy(x=>x,StringComparer.Ordinal).Last(); Require(File.ReadAllLines(last).Last()=="Liveleek capture: the game's process ended with code 0 (0).","the code is not in the log: "+File.ReadAllLines(last).Last());
                    // A crash: shown once, with everything in it.
                    pushed.Clear(); host.CrashTry(Program(Play+Fault,5)); Require(Until(()=>host.Crash!=null) && !Session(),"a crash is not shown, or would be offered again");
                    var seen=Report(host); string full=seen.GetProperty("full").GetString(), brief=seen.GetProperty("brief").GetString(), name=seen.GetProperty("file").GetString();
                    Require(pushed.Any(p=>p.Contains("The game crashed")) && seen.GetProperty("what").GetString().StartsWith("The game crashed.") && !seen.GetProperty("known").GetBoolean() && full.Contains("RTX 5070, 11943 MB, driver ") && full.Contains("Upscaler: fsr") && full.Contains("Trainer.asi") && full.Contains("Exit code:** 5") && !full.Contains("Jane") && !full.Contains("Zanzibar"),"the report: "+full);
                    foreach(string own in new[]{ Environment.UserName,Environment.MachineName }.Where(n=>n.Length>3)) Require(!Regex.IsMatch(full+brief,@"(?<![\p{L}\p{N}])"+Regex.Escape(own)+@"(?![\p{L}\p{N}])",RegexOptions.IgnoreCase),"this PC's or this account's name is in the report");
                    Require(File.ReadAllText(Path.Combine(logs,name)).Replace("\r\n","\n")==full && brief.Contains(name) && brief.Length<=seen.GetProperty("limit").GetInt32(),"the report's file");
                    // Each button. The page gives the text as the player left it, and no address.
                    JsonElement Press(string action,string form="full",string a=null,string b=null) { held=null; opened=null; var now=Ask(host,new { kind="crash", action, form, full=a ?? full, brief=b ?? brief }); return now.GetProperty("crash"); }
                    var after=Press("copy",a:full+"my words"); Require(held==(full+"my words").Replace("\n","\r\n") && opened==null && after.GetProperty("note").GetString().StartsWith("Copied") && after.GetProperty("full").GetString().EndsWith("my words") && File.ReadAllText(Path.Combine(logs,name)).EndsWith("my words"),"Copy"); full+="my words";
                    Press("copy","brief"); Require(held==brief.Replace("\n","\r\n"),"Copy of the short report");
                    Press("github","brief"); Require(held==full.Replace("\n","\r\n") && opened==CrashLinks.Issue && host.Crash.Note.Contains("box “Crash report”"),"GitHub: "+opened); Press("fluxer"); Require(held==brief.Replace("\n","\r\n") && opened==CrashLinks.Fluxer,"Fluxer: "+opened);
                    after=Press("fluxer",b:brief+new string('x',CrashLinks.FluxerLimit)); Require(held==null && opened==null && after.GetProperty("bad").GetBoolean() && after.GetProperty("note").GetString().Contains(brief.Length+" characters too long"),"a message that is too long: "+after.GetProperty("note").GetString());
                    Press("logs"); Require(opened==logs && held==null,"the logs folder");
                    busy=true; after=Press("github"); Require(opened==null && after.GetProperty("bad").GetBoolean() && after.GetProperty("note").GetString().Contains("Ctrl+C"),"a clipboard that is held"); busy=false;
                    bool refused=false; try { Press("https://example.com"); } catch(ArgumentException) { refused=true; } Require(refused && opened==null,"an unknown button");
                    Launcher.CrashOpen=_=>throw new System.ComponentModel.Win32Exception(5); after=Press("fluxer"); Require(after.GetProperty("bad").GetBoolean() && after.GetProperty("note").GetString().Contains(CrashLinks.Fluxer),"without a browser"); Launcher.CrashOpen=target=>opened=target;
                    Require(Press("close").ValueKind==JsonValueKind.Null && host.Crash==null && Ask(host,new { kind="crash", action="copy" }).GetProperty("crash").ValueKind==JsonValueKind.Null,"Close");
                    // Without a line and without a code that says more, Windows' event is asked for.
                    Launcher.CrashEvents=_=>new CrashEvent { Module="nvwgf2umx.dll", Code=0xC0000409 }; host.CrashTry(Program(Play,9)); Require(Until(()=>host.Crash!=null) && host.Crash.What.Contains("driver") && host.Crash.Full.Contains("Windows event log: failure in nvwgf2umx.dll"),"Windows' event"); Press("close");
                    // After a restart the second game's is asked for: by its number, or as another run from the same folder.
                    foreach(bool said in new[]{ true,false }) {
                        CrashAsk asked=null; Launcher.CrashEvents=ask=> { asked=ask; return new CrashEvent { Module="nvwgf2umx.dll", Code=0xC0000409 }; };
                        host.CrashTry(Program(Play+(said ? Info("02:21:01","larp_hle::modules::lifecycle","relaunch: started"+Field("pid","4242")) : "settings       menu: restarting\n")+Play,0)); int first=CrashSession.Load(install).Process;
                        Require(Until(()=>host.Crash!=null) && host.Crash.What.Contains("driver") && asked.Process==(said ? 4242 : null) && asked.Not==first && asked.Folder==install.Bin && asked.Since.Year==2026 && asked.Since.Day==22,"a crash after a restart"); Press("close");
                    }
                    Launcher.CrashEvents=_=>null;
                    // LARP_LOG that hides the close is noted with the run.
                    foreach(string level in new[]{ "warn","info","larp_gpu=info" }) {
                        var start=Program(Play+Fault,5); start.EnvironmentVariables["LARP_LOG"]=level; host.CrashTry(start); Require(CrashSession.Load(install)?.Quiet==(level!="info"),"the log's level is not noted: "+level);
                        Require(Until(()=>host.Crash!=null) && host.Crash.Reason.Contains("LARP_LOG")==(level!="info") && host.Crash.Full.Contains("LARP_LOG")==(level!="info"),"the log's level is not told: "+host.Crash?.Reason); Press("close");
                    }
                    // The classic window has the same text and buttons.
                    host.CrashTry(Program(Play+Lost("0x887A0006"),-2005270523)); Require(Until(()=>host.Crash!=null) && host.Crash.Full.Contains("0x887A0005"),"a lost card");
                    using(var classic=new CrashWindow(host,host.Crash)) {
                        var all=new List<Control>(); void Walk(Control c) { foreach(Control x in c.Controls) { all.Add(x); Walk(x); } } Walk(classic);
                        string buttons=String.Join("|",all.OfType<Button>().Select(b=>b.Text.Replace("&",""))); Require(buttons=="Copy report|Open GitHub issue|Open Fluxer|Open logs folder|Close" && classic.Report.Text.Contains("graphics card stopped answering") && !classic.Report.ReadOnly && classic.CancelButton!=null && classic.Report.AccessibleName.Length>0,"the classic window: "+buttons);
                        Require(!classic.Visible,"a window was shown");
                    }
                    Press("close");
                    // One report at a time there: its buttons act on the one that is shown.
                    var forms=new List<Form>(); var form=Launcher.CrashForm; Launcher.CrashForm=(window,_)=>forms.Add(window);
                    try {
                        using(var old=new Launcher(install,profile,null)) {
                            foreach(string id in new[]{ "one","two" }) old.CrashShow(new CrashShown { Id=id, What="It crashed.", Reason="No reason.", Advice=new string[0], Full="full "+id, Short="short "+id, File="", Folder=logs });
                            Require(forms.Count==2 && forms[0].IsDisposed && !forms[1].IsDisposed && old.Crash.Id=="two" && old.CrashOpened==forms[1],"two reports are open at once"); held=null; old.CrashAct("copy",false,null,null); Require(held=="full two","the buttons act on another report: "+held);
                        }
                    } finally { Launcher.CrashForm=form; foreach(var window in forms) window.Dispose(); }

                    // The benchmark: crashed, finished with a bad code, stopped.
                    BenchmarkTests.Files(install); BenchmarkTests.Player(install,profile,new DateTime(2026,12,20,18,30,0,DateTimeKind.Utc));
                    string result=null; ProcessStartInfo standing=null; Launcher.BenchmarkProgram=start=> { if(result!=null) File.WriteAllText(Path.Combine(start.EnvironmentVariables["LARP_BENCHMARK"],"results","result.json"),result); return standing; };
                    void Trial() { var now=Ask(host,new { kind="benchmark", action="start-own" }); Require(!now.GetProperty("failed").GetBoolean(),"the benchmark did not start: "+now.GetProperty("message").GetString()); }
                    standing=Program(Play+Fault,5); Trial(); Require(Until(()=>host.Crash!=null) && Report(host).GetProperty("benchmark").GetBoolean() && host.Crash.Full.Contains("benchmark run") && host.Crash.Full.Contains("**Mods:** off") && !host.WebRunning,"a benchmark that crashed"); Press("close");
                    // After a restart in the run, crashes.log is asked for the second game when the copied data is gone
                    // already: it is in the results by then. The names of the saves, gone too, are still taken out.
                    string label=SaveSearch.ReadContainer(Directory.EnumerateDirectories(Path.Combine(install.Data(profile),SaveSearch.Title,"saves"),"SARC*",SearchOption.AllDirectories).First()).Label; Require(label.Length>3,"the made-up save has no name");
                    string logged=label; standing=Program(Play+Info("02:21:01","larp_hle::modules::lifecycle","relaunch: started"+Field("pid","4242"))+Play,0); var plain=Launcher.BenchmarkProgram; string flight=null;
                    Launcher.BenchmarkProgram=start=> {
                        flight=start.EnvironmentVariables["LARP_BENCHMARK"]; var give=plain(start);
                        File.WriteAllText(Path.Combine(flight,"title",SaveSearch.Title,"crashes.log"),"unix time "+DateTimeOffset.UtcNow.AddMinutes(1).ToUnixTimeSeconds()+", process 4242\nlarp: panicked at a.rs:1:2: "+logged+"\n"+Fault+"\n");
                        File.WriteAllText(Path.Combine(flight,"title",SaveSearch.Title,"crash-1.dmp"),"inert"); return give;
                    };
                    Trial(); Require(Until(()=>host.Crash!=null) && host.Crash.Full.Contains("+0x577d579") && !host.Crash.Full.Contains(label) && !host.Crash.Short.Contains(label),"the second game of a benchmark: "+host.Crash?.Full);
                    Require(host.Crash.Run==Path.GetFileName(flight) && !Directory.Exists(Path.Combine(flight,"title")) && File.Exists(Path.Combine(flight,"results","crashes.log")) && File.Exists(Path.Combine(flight,"results","crash-1.dmp")),"what the game wrote about its crash is gone");
                    Launcher.BenchmarkProgram=plain; Press("close"); Require(!Until(()=>host.Crash!=null,150) && Ask(host,new { kind="poll" }).GetProperty("benchmark").GetProperty("advice").ValueKind==JsonValueKind.Null,"settings are advised after a crash");
                    result="{\"format\":\"liveleek-benchmark-1\",\"finished\":true,\"game\":{\"fps\":30}}"; standing=Program(Play,1); Trial(); Require(Until(()=>!Session() && !host.WebRunning) && !Until(()=>host.Crash!=null,200),"a finished benchmark is shown as a crash");
                    result=null; standing=Quiet("ping.exe","-n 60 127.0.0.1"); var patience=Launcher.BenchmarkPatience; Launcher.BenchmarkPatience=TimeSpan.FromMilliseconds(300); Trial(); Ask(host,new { kind="benchmark", action="stop" }); Require(Until(()=>{ Ask(host,new { kind="benchmark", action="stop" }); return !Session() && !host.WebRunning; }) && !Until(()=>host.Crash!=null,200),"a stopped benchmark is shown as a crash"); Launcher.BenchmarkPatience=patience; Launcher.BenchmarkProgram=program;

                    // The window goes while the game runs; then the launcher starts again.
                    host.CrashTry(Quiet("ping.exe","-n 60 127.0.0.1")); children.Add(Process.GetProcessById(CrashSession.Load(install).Process));
                }
                var note=CrashSession.Load(install); children[0].Kill(); children[0].WaitForExit(); Require(Until(()=>CrashSession.Load(install)?.Code!=null),"the end is not noted once the window is gone"); CrashSession.Forget(install);

                CrashShown Offered(CrashSession session,bool crashed) {
                    session.Save(install);
                    using(var host=new Launcher(install,profile,null,true)) { host.StartWeb(new UiState { Tour=UiState.TourNow },false,_=>{ }); Until(()=>host.Crash!=null || !Session()); Until(()=>host.Crash!=null,crashed ? 15000 : 800); return host.Crash; }
                }
                CrashSession Gone() { string log=Path.Combine(logs,"liveleek-old.log"); File.WriteAllText(log,Play); return new CrashSession { Version="1.3.58.ribbit", Process=note.Process, Started=note.Started, Owner=note.Process, OwnerStarted=note.Started, Log=log, Data=note.Data, Settings=note.Settings, Mods=note.Mods }; }
                Require(note.Data.EndsWith(SaveSearch.Title,StringComparison.OrdinalIgnoreCase) && Offered(Gone(),false)==null && !Session(),"a run without any sign of a crash is offered");
                Directory.CreateDirectory(note.Data); File.WriteAllText(Path.Combine(note.Data,"crashes.log"),"unix time "+new DateTimeOffset(new DateTime(note.Started,DateTimeKind.Utc)).ToUnixTimeSeconds()+", process "+note.Process+"\n"+Fault+"\n");
                var late=Offered(Gone(),true); Require(late!=null && late.Full.Contains("+0x577d579") && late.Full.Contains("Exit code:** not seen") && !Session(),"a crash without the launcher is not offered at its next start");
                using(var again=new Launcher(install,profile,null,true)) { again.StartWeb(new UiState { Tour=UiState.TourNow },false,_=>{ }); Require(!Until(()=>again.Crash!=null,300),"it is offered twice"); }
                var ended=Gone(); ended.Code=5; ended.Ended=ended.Started+TimeSpan.TicksPerMinute; Require(Offered(ended,true)?.Full.Contains("1 min 0 s")==true,"a crash whose window never came is not offered");
                // Another launcher waits for that game; a file that is damaged; a game that still runs.
                var other=Process.Start(Quiet("ping.exe","-n 60 127.0.0.1")); children.Add(other); var theirs=Gone(); theirs.Owner=other.Id; theirs.OwnerStarted=other.StartTime.ToUniversalTime().Ticks; theirs.Save(install);
                using(var second=new Launcher(install,profile,null,true)) { second.StartWeb(new UiState { Tour=UiState.TourNow },false,_=>{ }); Require(!Until(()=>second.Crash!=null || !Session(),400),"another launcher's run is judged"); }
                foreach(string bad in new[]{ "","{","null","[]","{\"Process\":-1}","{\"Process\":5,\"Started\":1,\"Log\":\"\"}","{\"Process\":\"x\"}" }) { File.WriteAllText(CrashSession.FileFor(install),bad); Require(CrashSession.Load(install)==null,"a damaged note is used: "+bad); }
                var running=Gone(); running.Process=other.Id; running.Started=other.StartTime.ToUniversalTime().Ticks; running.Save(install);
                // Its copies stay while it runs, and go when it has ended.
                string orphan=Path.Combine(BenchmarkRun.Root(install),"run-20261222-202020"), copies=Path.Combine(orphan,"title"); Install.Write(Path.Combine(copies,"x","save"),"x"); Install.Write(Path.Combine(orphan,"results","result.json"),"{}");
                var programs=SaveSearch.ProcessNames; var young=BenchmarkRun.Young; BenchmarkRun.Young=TimeSpan.Zero; int number=other.Id; long since=running.Started;
                SaveSearch.ProcessNames=()=> { using(var there=CrashSession.Alive(number,since)) return new HashSet<string>(StringComparer.OrdinalIgnoreCase) { there!=null ? "larp" : "explorer" }; };
                using(var third=new Launcher(install,profile,null,true)) {
                    third.StartWeb(new UiState { Tour=UiState.TourNow },false,_=>{ }); Require(Until(()=>CrashSession.Load(install)?.Owner==Environment.ProcessId) && !Until(()=>third.Crash!=null,300),"a game that runs is shown as crashed");
                    Require(Directory.Exists(copies),"the copies of a benchmark that runs were cleaned away");
                    File.AppendAllText(Path.Combine(note.Data,"crashes.log"),"unix time "+DateTimeOffset.UtcNow.ToUnixTimeSeconds()+", process "+other.Id+"\n"+Lost("0x887A0006")+"\n"); other.Kill();
                    Require(Until(()=>third.Crash!=null) && third.Crash.What.Contains("stopped answering") && !Session(),"the end of a game an earlier launcher started");
                    Require(Until(()=>!Directory.Exists(copies)) && File.Exists(Path.Combine(orphan,"results","result.json")),"the copies stayed after the game an earlier launcher started had ended");
                }
                SaveSearch.ProcessNames=programs; BenchmarkRun.Young=young;
                // The same, but nothing was written anywhere: only its code tells, and 1 tells nothing.
                foreach(int code in new[]{ -1073741819,1 }) {
                    var late2=Process.Start(Quiet("cmd.exe","/d /c ping -n 3 127.0.0.1 >nul & exit "+code)); children.Add(late2); running=Gone(); running.Process=late2.Id; running.Started=late2.StartTime.ToUniversalTime().Ticks; running.Save(install);
                    using(var fourth=new Launcher(install,profile,null,true)) {
                        fourth.StartWeb(new UiState { Tour=UiState.TourNow },false,_=>{ }); Require(Until(()=>fourth.Crash!=null || !Session()) && (code==1 ? !Until(()=>fourth.Crash!=null,300) : Until(()=>fourth.Crash!=null) && fourth.Crash.What.StartsWith("The game crashed.") && fourth.Crash.Reason.Contains("launcher was not open") && fourth.Crash.Full.Contains("0xC0000005")),"code "+code+" of a game an earlier launcher started: "+fourth.Crash?.What);
                    }
                }
            } finally {
                Launcher.CrashClipboard=clipboard; Launcher.CrashOpen=open; Launcher.CrashEvents=events; Launcher.BenchmarkProgram=program;
                foreach(var child in children) { try { if(!child.HasExited) child.Kill(); } catch(InvalidOperationException) { } child.Dispose(); }
                for(int again=40;Directory.Exists(root);again--) try { Directory.Delete(root,true); } catch(IOException) when(again>0) { Thread.Sleep(50); } catch(UnauthorizedAccessException) when(again>0) { Thread.Sleep(50); }
            }
        }
    }
}
