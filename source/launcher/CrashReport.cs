using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;

namespace Liveleek {
    // The crash report (1.3.58): how a run ended is judged from the game's log, crashes.log, the
    // exit code and Windows' own event log; a short text is made that the player can post.
    // Everything in this file works on texts and numbers, so it is tested without a game.
    // CrashWindow.cs holds what the launcher does with it. Nothing here sends anything.

    /// Both places a report can be posted. The only place these links are written.
    internal static class CrashLinks {
        /// Opens the crash form (.github/ISSUE_TEMPLATE/crash_report.yml); its large box is called "Crash report".
        internal const string Issue="https://github.com/vashle-da-best/Liveleek/issues/new?template=crash_report.yml&title=Crash%20report";
        internal const string Fluxer="https://fluxer.gg/OA2xEDKf";
        /// Characters in one Fluxer message of a free account (fluxer.com/help/fluxer-vs-discord).
        internal const int FluxerLimit=2000;
    }

    /// What one run of the game said, as far as it matters here.
    internal sealed class CrashScan {
        internal const string GameBuild="b99f876b74d4a77f";
        const int LongLine=1000000, Piece=2000;

        internal int Lines;
        /// Numbers of lines; -1: not seen.
        internal int Close=-1, Crash=-1;
        internal bool Relaunched, Preloaded, Picture, Info, BenchmarkOver, ExitWatchdog;
        internal bool Gpu, Aborted, NoUnwind;
        internal uint? DeviceError, Exception;
        internal string Module, Offset, Detail, Failure, Stopped, Panic, Error, Unsupported, CheckLost;
        internal long? Exits;
        internal bool AllocationFailed;
        /// The second game of a restart: its number, if the log says it, and the last time before it.
        internal int? RestartPid;
        internal DateTime? RestartAt;
        internal string Adapter, Vram, Build;
        /// A file that is damaged or could not be read whole; null when all is well.
        internal string Problem;
        internal readonly List<string> Mods=new List<string>();
        /// The crash's own lines.
        internal readonly List<string> Block=new List<string>();
        internal string FpsLine, MemoryLine;
        /// The last line in which Windows refused memory. A report whose reason rests on it shows it.
        internal string RefusedLine;

        sealed class Note { public string Text; public int Count, Order; }
        readonly Dictionary<string,Note> notes=new Dictionary<string,Note>();
        string stamp;
        DateTime? refusedAt, pageFileAt, end;
        int frames;

        /// Warnings and errors before the crash line, each kind once, oldest first.
        internal IEnumerable<string> Notes(int most) {
            return notes.Values.OrderByDescending(n=>n.Order).Take(most).OrderBy(n=>n.Order).Select(n=>(n.Count>1 ? "(x"+n.Count+") " : "")+n.Text);
        }
        /// Refused in the last minute before the crash line, or before the end: refusals can come and go.
        internal bool MemoryBefore { get { return Near(refusedAt); } }
        internal bool PageFileBefore { get { return Near(pageFileAt); } }
        bool Near(DateTime? at) { return at!=null && end!=null && (end.Value-at.Value).TotalSeconds is >= -1 and <= 60; }

        static readonly Regex Traced=new Regex(@"^(\d{4}-\d\d-\d\dT(\d\d:\d\d:\d\d)\S*)\s+(TRACE|DEBUG|INFO|WARN|ERROR)\s+([\w:]{1,120}): (.*)$",RegexOptions.CultureInvariant|RegexOptions.Singleline);
        static readonly Regex Unhandled=new Regex(@"unhandled exception 0x([0-9a-fA-F]{8})(?: at (?:([\w .()-]{1,80}?)\+)?(0x[0-9a-fA-F]+))?(.*)$",RegexOptions.CultureInvariant);
        static readonly Regex Frame=new Regex(@"^\s*#\d+\s+(?:[\w.()-]{1,80}\+)?0x[0-9a-fA-F]+\s*$",RegexOptions.CultureInvariant);
        static readonly Regex Adaptered=new Regex(@"adapter=(.{1,100}?)\s+vendor=\S+\s+vram_mb=(\d{1,7})",RegexOptions.CultureInvariant);
        static readonly Regex Loaded=new Regex(@"^Mod ([\w .+-]{1,60}) loaded \(.*?([^\\/]{1,80})\)\.\s*$",RegexOptions.CultureInvariant);
        static readonly Regex Hex=new Regex(@"0x[0-9a-fA-F]+|[0-9a-fA-F]{16}|\d+",RegexOptions.CultureInvariant);
        static readonly Regex Result=new Regex(@"\(0x([0-9A-Fa-f]{8})\)",RegexOptions.CultureInvariant);

        /// Without colour codes and other characters that are not to be seen.
        internal static string Plain(string line) {
            var text=new StringBuilder(line.Length);
            for(int i=0;i<line.Length;i++) {
                char c=line[i];
                if(c=='\x1b') {
                    if(i+1<line.Length && line[i+1]=='[') { i+=2; while(i<line.Length && !(line[i]>='@' && line[i]<='~')) i++; }
                    continue;
                }
                if(c=='\t') { text.Append(' '); continue; }
                if(c>=' ' && c<'\x7f') { text.Append(c); continue; }
                if(Char.IsSurrogate(c)) {
                    // Half a character alone cannot be copied or sent as text.
                    if(Char.IsHighSurrogate(c) && i+1<line.Length && Char.IsLowSurrogate(line[i+1])) text.Append(c).Append(line[++i]);
                    continue;
                }
                // Marks nobody sees, and those that turn the direction of a text round.
                var kind=Char.GetUnicodeCategory(c);
                if(kind==UnicodeCategory.Control || kind==UnicodeCategory.Format || kind==UnicodeCategory.LineSeparator || kind==UnicodeCategory.ParagraphSeparator) continue;
                text.Append(c);
            }
            return text.ToString();
        }
        static DateTime? Time(string stamp) {
            return DateTime.TryParse(stamp,CultureInfo.InvariantCulture,DateTimeStyles.AdjustToUniversal|DateTimeStyles.AssumeUniversal,out var at) ? at : (DateTime?)null;
        }
        static bool Has(string line,string part) { return line.Contains(part,StringComparison.Ordinal); }
        internal static string Cut(string text,int most) {
            if(text.Length<=most) return text;
            int end=most-1; if(end>0 && Char.IsHighSurrogate(text[end-1])) end--;
            return text.Substring(0,end)+"…";
        }
        /// For a text that is cleaned later: never cut inside a word, or half a name would not be known.
        static string Part(string text) {
            text=text.Trim(); if(text.Length<=Piece) return text;
            int end=text.LastIndexOf(' ',Piece); return end<=0 ? "(a very long line)" : text.Substring(0,end)+" …";
        }
        /// What a card failure's line says without its breadcrumbs, which can be 200,000 characters long.
        static string Failing(string text) {
            int at=text.IndexOf("device removed: ",StringComparison.Ordinal);
            if(at<0) return Part(text);
            string why=text.Substring(at), head=text.Substring(0,at);
            int stop=why.IndexOf(';'); if(stop>0) why=why.Substring(0,stop);
            stop=head.IndexOf(';'); if(stop>0) head=head.Substring(0,stop);
            return Part(head)+"; "+Part(why);
        }
        void Crashed() { if(Crash<0) { Crash=Lines; end=Time(stamp); } }
        void Add(string text) { if(Block.Count<20) Block.Add(text); }

        internal void Line(string raw) {
            Lines++;
            string line=raw.Length>0 && (raw[0]<' ' || Lines==1 || raw.Contains('\x1b')) ? Plain(raw) : raw;
            string level=null, target="", text=line, clock=null;
            if(line.Length>28 && line[4]=='-' && line[10]=='T') {
                var m=Traced.Match(line);
                if(m.Success) { stamp=m.Groups[1].Value; clock=m.Groups[2].Value; level=m.Groups[3].Value; target=m.Groups[4].Value; text=m.Groups[5].Value; }
            }
            if(level=="INFO") Info=true;
            // The game's own lines hold the address and the facts its maker's crash uploader sends.
            if(level!=null && (target=="title" || target.StartsWith("title:",StringComparison.Ordinal)) || Has(text,"BacktraceBreakpad")) return;
            if(frames>0) {
                if(Frame.IsMatch(line)) { frames--; Add(line.TrimEnd()); return; }
                if(!line.StartsWith("  r",StringComparison.Ordinal)) frames=0;
            }

            // ---- ends that are meant
            if(Has(text,"title: constraining then suspending (")) {
                if(Has(text,"(the benchmark is over)")) BenchmarkOver=true;
                if(Close<0) Close=Lines;
                return;
            }
            if(level!=null && Has(text,"relaunch: started") || line.StartsWith("settings ",StringComparison.Ordinal) && line.TrimEnd().EndsWith("menu: restarting",StringComparison.Ordinal)) {
                // A second game writes on in the same log: what the first said of its own end is over.
                if(Crash<0) {
                    Relaunched=true; Close=-1; Exits=null; Picture=false; refusedAt=pageFileAt=null; RestartAt=Time(stamp);
                    var second=level==null ? null : Regex.Match(text,@"\bpid=(\d{1,10})\b"); RestartPid=second!=null && Int32.TryParse(second.Groups[1].Value,NumberStyles.None,CultureInfo.InvariantCulture,out int pid) ? pid : null;
                }
                return;
            }
            if(level!=null && Has(text,"pipelines: preload done, leaving")) { Preloaded=true; return; }
            if(Has(text,"process exit: ending other threads")) ExitWatchdog=true;

            // ---- facts
            if(level=="INFO") {
                if(Has(text," fps, ")) { Picture=true; if(Crash<0) FpsLine=clock+" "+Part(text); return; }
                if(Has(text,"card memory, the system's count")) { if(Crash<0) MemoryLine=clock+" "+Part(text); return; }
                if(Adapter==null && Has(text,"selected high-performance adapter")) {
                    var a=Adaptered.Match(text); if(a.Success) { Adapter=a.Groups[1].Value.Trim(); Vram=a.Groups[2].Value; }
                    return;
                }
            }
            if(level==null) {
                if(Build==null && line.StartsWith("build ",StringComparison.Ordinal)) { var b=Regex.Match(line,@"\(([0-9a-f]{16})[0-9a-f]*\)"); if(b.Success) Build=b.Groups[1].Value; }
                if(Mods.Count<100 && line.StartsWith("Mod ",StringComparison.Ordinal)) { var m=Loaded.Match(line); if(m.Success) { Mods.Add(m.Groups[2].Value.Trim()); return; } }
                // What the program itself ends on: "Error: <what>".
                if(Error==null && line.StartsWith("Error: ",StringComparison.Ordinal)) { Error=Part(line.Substring(7)); return; }
                if(line.StartsWith("title exited with ",StringComparison.Ordinal) && Int64.TryParse(line.Substring(18).Trim(),NumberStyles.AllowLeadingSign,CultureInfo.InvariantCulture,out long n)) { Exits=n; return; }
            }
            if(level!=null && (Has(text,"title: exits") || Has(text,"title: terminates the process"))) {
                var c=Regex.Match(text,@"\bcode=(-?\d{1,12})\b"); if(c.Success) Exits=Int64.Parse(c.Groups[1].Value,CultureInfo.InvariantCulture);
                return;
            }

            // ---- memory
            if(level==null && Has(line,"memory allocation of ") && Has(line," bytes failed")) {
                if(Close<0) { AllocationFailed=true; Add(Part(line)); Crashed(); }
                return;
            }
            if(Crash<0) {
                bool refused=Has(text,"0x8007000E") || Has(text,"out of memory creating a heap"), full=Has(text,"(os error 1455)") || Has(text,"The paging file is too small");
                if(refused) refusedAt=Time(stamp);
                if(full) pageFileAt=Time(stamp);
                if(refused || full) RefusedLine=(level==null ? "" : clock+" "+level+" "+target+": ")+Part(text);
            }

            // ---- crashes
            int found=text.IndexOf("host device: unsupported GPU:",StringComparison.Ordinal);
            if(found>=0) { if(Unsupported==null) { Unsupported=Part(text.Substring(found+29)); Add(Part(text)); } Crashed(); return; }
            if(Has(text,"lost during the native 16-bit shader check")) { if(CheckLost==null) { CheckLost=Failing(text); Add(CheckLost); } Crashed(); return; }
            found=text.IndexOf("host GPU failure:",StringComparison.Ordinal);
            if(found>=0) {
                if(!Gpu) {
                    Gpu=true; Failure=Failing(text.Substring(found+17));
                    int removed=text.IndexOf("device removed: ",found,StringComparison.Ordinal);
                    if(removed>=0) { var hr=Result.Match(text,removed); if(hr.Success) DeviceError=Convert.ToUInt32(hr.Groups[1].Value,16); }
                    Add("host GPU failure: "+Failure);
                }
                Crashed(); return;
            }
            found=text.IndexOf("unhandled exception 0x",StringComparison.Ordinal);
            if(found>=0) {
                var u=Unhandled.Match(Part(text.Substring(found)));
                if(u.Success) {
                    if(Exception==null) {
                        Exception=Convert.ToUInt32(u.Groups[1].Value,16); Detail=u.Groups[4].Value.Trim();
                        Module=u.Groups[2].Success ? u.Groups[2].Value.Trim() : null; Offset=u.Groups[3].Success ? u.Groups[3].Value.ToLowerInvariant() : null;
                    }
                    frames=12; Add(u.Value); Crashed(); return;
                }
            }
            if(Has(text,"host abort (the process exits with code 3)") || level!=null && (Has(text,"title: aborts") || Has(text,"title: calls terminate"))) { Aborted=true; Add(Part(text)); Crashed(); return; }
            if((level==null || level=="ERROR") && (text.EndsWith("; stopping",StringComparison.Ordinal) || Has(text,"with no call of it pending") || line.StartsWith("larp: unimplemented import",StringComparison.Ordinal))) {
                if(Stopped==null) Stopped=Part(text); Add(Part(text)); Crashed(); return;
            }
            // A panic is no end by itself: other threads of the game go on, or it is caught.
            if(Has(text,"panic in a function that cannot unwind")) NoUnwind=true;
            if(Has(text,"larp: panic on thread") || level==null && Has(line,"panicked at ")) { if(Panic==null) Panic=Part(text); return; }

            // ---- what is worth keeping of the rest
            if(Crash<0 && (level=="WARN" || level=="ERROR")) {
                string key=target+Hex.Replace(text.Length>300 ? text.Substring(0,300) : text,"#"); if(key.Length>90) key=key.Substring(0,90);
                if(!notes.TryGetValue(key,out var note)) {
                    if(notes.Count>=400) foreach(string old in notes.OrderBy(x=>x.Value.Order).Take(200).Select(x=>x.Key).ToList()) notes.Remove(old);
                    notes[key]=note=new Note();
                }
                note.Count++; note.Order=Lines; note.Text=clock+" "+level+" "+target+": "+Part(text);
            }
        }

        /// Line by line; one longer than a million characters loses its rest and never fills the memory.
        void Feed(TextReader reader) {
            var buffer=new char[64*1024]; var line=new StringBuilder(); int got;
            Action<int,int> take=(from,to)=>{ int n=Math.Min(to-from,LongLine-line.Length); if(n>0) line.Append(buffer,from,n); };
            while((got=reader.Read(buffer,0,buffer.Length))>0) {
                int from=0;
                for(int i=0;i<got;i++) if(buffer[i]=='\n') { take(from,i); from=i+1; Line(line.ToString().TrimEnd('\r')); line.Clear(); }
                take(from,got);
            }
            if(line.Length>0) Line(line.ToString().TrimEnd('\r'));
            if(Crash<0) end=Time(stamp);
        }
        internal static CrashScan Text(string text) { var scan=new CrashScan(); scan.Feed(new StringReader(text ?? "")); return scan; }

        internal static long HeadBytes=4L<<20, TailBytes=128L<<20;
        static bool Unreadable(Exception e) { return e is IOException || e is UnauthorizedAccessException || e is ArgumentException || e is NotSupportedException; }
        static FileStream Open(string file) {
            for(int again=4;;again--) try { return new FileStream(file,FileMode.Open,FileAccess.Read,FileShare.ReadWrite|FileShare.Delete,256*1024); }
            catch(IOException e) when(again>0 && !(e is FileNotFoundException) && !(e is DirectoryNotFoundException)) { System.Threading.Thread.Sleep(150); }
        }
        /// Never throws: a log that is missing, locked or damaged gives what could be read.
        internal static CrashScan Read(string file) {
            var scan=new CrashScan();
            try {
                using(var stream=Open(file)) {
                    long length=stream.Length;
                    if(length>HeadBytes+TailBytes) {
                        // Larger than the launcher ever writes one: its start and its end.
                        var head=new byte[HeadBytes]; int n=stream.ReadAtLeast(head,head.Length,false);
                        scan.Feed(new StreamReader(new MemoryStream(head,0,n),Encoding.UTF8));
                        stream.Position=length-TailBytes; scan.Problem="The log is very long. Its middle was left out.";
                    }
                    scan.Feed(new StreamReader(stream,Encoding.UTF8));
                }
                if(scan.Lines==0) scan.Problem="The log is empty.";
            }
            catch(Exception e) when(Unreadable(e)) { scan.Problem=e is FileNotFoundException || e is DirectoryNotFoundException ? "The log is not there." : "The log could not be read."; }
            return scan;
        }
        /// The entries of one run in crashes.log, which is never emptied: by process (null: any) and
        /// time. The newest are at its end, so its last megabytes are enough. Null: none.
        internal static string Entries(string file,int? process,DateTime sinceUtc) {
            try {
                string text;
                using(var stream=Open(file)) {
                    if(stream.Length>8<<20) stream.Position=stream.Length-(8<<20);
                    text=new StreamReader(stream,Encoding.UTF8).ReadToEnd();
                }
                long since=new DateTimeOffset(DateTime.SpecifyKind(sinceUtc,DateTimeKind.Utc)).ToUnixTimeSeconds()-2;
                var heads=Regex.Matches(text,@"^unix time (\d{1,12}), process (\d{1,10})\r?$",RegexOptions.Multiline|RegexOptions.CultureInvariant);
                var found=new StringBuilder();
                for(int i=0;i<heads.Count;i++) {
                    if(Int64.Parse(heads[i].Groups[1].Value,CultureInfo.InvariantCulture)<since || process!=null && heads[i].Groups[2].Value!=process.Value.ToString(CultureInfo.InvariantCulture)) continue;
                    int from=heads[i].Index+heads[i].Length, to=i+1<heads.Count ? heads[i+1].Index : text.Length;
                    found.Append(text,from,to-from).Append('\n');
                }
                return found.Length==0 ? null : found.ToString();
            } catch(Exception e) when(Unreadable(e)) { return null; }
        }
    }

    /// What Windows wrote in its own event log of a process: 1000 a crash, 1002 one that hung.
    internal sealed class CrashEvent { internal bool Hang; internal string Module; internal uint Code; }
    /// Which one is looked for: that of a process or, when a restart did not say its number, that of
    /// any run of the game in this folder but the first.
    internal sealed class CrashAsk { internal int? Process; internal int Not; internal string Folder; internal DateTime Since; }

    internal sealed class CrashVerdict {
        /// A short word for the tests: hung, removed, memory, unsupported, ...
        internal string Kind, What, Reason;
        /// What the log cannot show, said behind the reason; null: nothing.
        internal string Gap;
        internal readonly List<string> Advice=new List<string>();
        /// False: the reason is that nobody knows it.
        internal bool Known;
        /// The reason as it is shown.
        internal string Told { get { return Gap==null ? Reason : Reason+" "+Gap; } }
    }

    /// Everything a judgement needs.
    internal sealed class CrashCase {
        /// Null: nobody saw it.
        internal int? Code;
        /// The launcher that started the game had gone: the log stops there, and a close was not seen.
        internal bool Detached;
        internal bool ModsOn, Diagnostic;
        /// LARP_LOG leaves ordinary lines out, a normal close among them.
        internal bool Quiet;
        internal CrashScan Log=new CrashScan(), Entry;
        internal CrashEvent Event;
    }

    internal static class CrashJudge {
        internal const string Unknown="The cause is not known.";
        const string Report="Send the report, so that it can be looked into.", Again="Start the game again. If it happens again, send the report.",
            DriverUpdate="Update or reinstall the graphics driver.", DriverBack="Update the graphics driver, or go back to the version you had before.";

        internal static string Hex(int code) { uint c=(uint)code; return c<=0xffff ? c.ToString(CultureInfo.InvariantCulture) : "0x"+c.ToString("X8",CultureInfo.InvariantCulture); }
        static CrashVerdict Say(string kind,string what,string reason,params string[] advice) {
            var v=new CrashVerdict { Kind=kind, What=what, Reason=reason ?? Unknown, Known=reason!=null };
            v.Advice.AddRange(advice.Where(a=>a!=null).Take(2)); return v;
        }
        static readonly Regex Driver=new Regex(@"^(_?nv|amdxc|amdxx|amdvlk|ati|igd|igc|igxe)[\w-]*\.(dll|sys)$",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant);
        /// Files that come with Liveleek, not with the driver: DLSS's models and Streamline.
        static readonly Regex Dlss=new Regex(@"^(nvngx_[\w-]+|sl\.[\w.-]+)\.dll$",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant);
        static string DlssAdvice(string file) {
            return Has(file,"dlssd") ? "Switch DLSS Ray Reconstruction off once (Settings, Launch) and see whether it still happens." :
                Has(file,"dlssg") || Has(file,"dlss_g") || file.StartsWith("sl.",StringComparison.OrdinalIgnoreCase) ? "Switch frame generation off once (Settings, Launch) and see whether it still happens." :
                "Choose another upscaler than DLSS once (Settings, Launch) and see whether it still happens.";
        }
        static readonly Regex Windows=new Regex(@"^(ntdll|kernel32|kernelbase|ucrtbase|msvcrt|vcruntime\w*|msvcp\w*|combase|user32|gdi32\w*|win32u|dxgi|d3d12|d3d12core|directstorage\w*)\.dll$",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant);
        static bool Has(string text,string part) { return text.Contains(part,StringComparison.OrdinalIgnoreCase); }

        /// Whichever of the two holds a crash: the log, or the run's entries in crashes.log.
        static CrashScan Best(CrashCase c) { return c.Log.Crash<0 && c.Entry!=null && c.Entry.Crash>=0 ? c.Entry : c.Log; }
        /// An end that was meant, whatever the code: nothing is shown.
        static bool Meant(CrashCase c) { return Ended(c) || Restarted(c) && c.Event==null; }
        /// The second game of a restart: its code is not seen here, only its lines and Windows' event.
        static bool Restarted(CrashCase c) { return c.Log.Relaunched && Best(c).Crash<0; }
        static bool Ended(CrashCase c) {
            var log=c.Log;
            if(log.BenchmarkOver && (log.Crash<0 || log.Close<log.Crash)) return true;
            if(log.Preloaded && log.Crash<0) return true;
            // Closed first, and only then something failed: the player had left already.
            if(log.Close>=0 && (log.Crash<0 || log.Close<log.Crash)) return true;
            // Memory that fails after a close is known to happen, and such a log does not show the close.
            return c.Quiet && Best(c).AllocationFailed;
        }
        /// A code no normal end gives. 0xC000013A is a console that was closed.
        static bool Bad(uint code) { return code>=0xC0000000 && code<0xF0000000 && code!=0xC000013A || code==0x80000003; }
        /// Whether the texts leave the ending open, so that Windows' event log is worth waiting for.
        internal static bool WantsEvent(CrashCase c) { return !Ended(c) && Best(c).Crash<0 && (c.Detached || Restarted(c) || c.Code!=0 && c.Code!=78 && c.Log.Error==null); }

        /// Null for every end that is none of the player's worry.
        internal static CrashVerdict Judge(CrashCase c) {
            var v=Decide(c); if(v==null) return null;
            // Refused memory is no proof by itself: the game can go on without it. So it is only told.
            if(!c.Detached && Best(c).Crash<0 && Refused(c.Log) && !(v.Kind is "memory" or "card-memory" or "frozen")) {
                const string told="Windows had refused the game more memory shortly before. Whether that ended it is not known.";
                string first=v.Known ? v.Advice.FirstOrDefault() : null; v.Reason=v.Known ? v.Reason+" "+told : told; v.Known=true;
                v.Advice.Clear(); if(first!=null) v.Advice.Add(first); v.Advice.Add(MemoryAdvice);
            }
            if(c.Log.Close<0) v.Gap=c.Detached ? "The launcher was not open at the end, so it cannot tell whether you were closing the game." :
                c.Quiet ? "The log leaves out ordinary lines (LARP_LOG), so it cannot tell whether you were closing the game." : null;
            return v;
        }
        const string MemoryAdvice="Close other programs, and let Windows manage the size of its page file.";
        static bool Refused(CrashScan log) { return log.MemoryBefore || log.PageFileBefore; }
        static CrashVerdict Decide(CrashCase c) {
            if(Meant(c)) return null;
            var s=Best(c); int? code=c.Log.Relaunched ? null : c.Code;
            // Told to end, but slow: the runtime's guard then ends it with 1.
            if(code==1 && s.ExitWatchdog) code=(int)(s.Exits ?? 0);
            string mods=c.ModsOn ? "Try once with Mods switched off." : null;
            string diagnose=c.Diagnostic ? null : "If it happens again, switch on Diagnostic mode (Settings, Performance) once. The next report then says where the card stopped.";
            // Before the first picture: only said when the log can tell.
            bool early=s.Info && !s.Picture && s.Problem==null;

            // ---- what the texts say outright
            if(s.Gpu) {
                if(Refused(c.Log))
                    return Say("card-memory","The game ran out of memory, and then the graphics card was lost.","Just before, Windows refused to give the game more memory. The log does not say whether it was the card's memory or the PC's.",
                        "Lower the resolution or the texture settings.",MemoryAdvice);
                switch(s.DeviceError) {
                    case null: return Say("layer","The graphics part of Liveleek could not go on, and the game was closed.",String.IsNullOrEmpty(s.Failure) ? null : "It says: "+s.Failure,Report);
                    case 0x887A0006: return Say("hung","The graphics card stopped answering, and the game was closed.","Windows reports a graphics card that hung (device hung). Why it hung is not known.",
                        "If the card is overclocked or undervolted, set it back to normal and try again.",diagnose);
                    case 0x887A0007: return Say("reset","Windows reset the graphics card, and the game was closed.","Why it was reset is not known.",DriverUpdate,diagnose);
                    case 0x887A0020: return Say("driver-error","The graphics card was lost, and the game was closed.","Windows reports an error inside the graphics driver.",DriverBack,diagnose);
                    default: return Say("removed","Windows took the graphics card away from the game, and the game was closed.","Windows reports a graphics card that was removed (device removed). Why is not known.",DriverUpdate,diagnose);
                }
            }
            if(s.Exception!=null) return Fault(s,s.Exception.Value,mods);
            if(s.CheckLost!=null) return Say("check","The game did not start: the graphics card was lost during a check at the start.","The card stopped working for a moment. That does not mean the game cannot run on it.","Restart the PC and try again.",DriverUpdate);
            const string twoCards="If this PC has two graphics cards, choose the faster one for larp.exe in Windows' graphics settings.";
            // Only refused while Ray tracing is on (larp-gpu, require_ray_queries).
            if(s.Unsupported!=null && Has(s.Unsupported,"ray tracing")) return Say("no-rt","The game did not start: this graphics card offers no ray tracing.","Ray tracing is switched on, and Liveleek does not start the game then.",
                "To try it without, switch Ray tracing off (Settings, Launch). The game may then stand still or crash in 3D scenes.",twoCards);
            if(s.Unsupported!=null) return Say("unsupported","The game did not start: this graphics card cannot run it.",Has(s.Unsupported,"mesh shader") ? "It does not offer mesh shaders, which the game needs." : "Liveleek says: "+s.Unsupported,twoCards);
            if(code==78) return Say("unsupported","The game did not start: Liveleek stopped at the check of the graphics card.","The card may lack something the game needs. The log does not say what.",twoCards,Report);
            if(code==0) {
                // Closed in good order. Only a game that never got as far as a picture did not mean to.
                return early && !c.Detached ? Say("start","The game closed while it was starting, before the first picture.",null,Again,mods) : null;
            }
            if(s.AllocationFailed || code==unchecked((int)0xC0000017) || code==unchecked((int)0xC000012D))
                return Say("memory","Windows ran out of memory, and the game was closed.","Windows refused to give the game more memory. The PC's memory and its page file together were most likely full.","Let Windows manage the size of the page file, and keep free space on that drive.","Close other programs before you play.");
            if(s.Stopped!=null) return Say("stopped","Liveleek stopped the game itself.","It says: "+s.Stopped,Report);
            if(s.Aborted || code==3) return Say("abort","A part of the game gave up, and the game was closed.",null,mods,Report);

            // ---- what Windows says
            if(c.Event!=null && !c.Event.Hang) {
                string file=c.Event.Module ?? "";
                if(Dlss.IsMatch(file)) return Say("dlss","The game crashed inside DLSS.","Windows names the file "+file+" as the place of the failure. The cause is not known.",DlssAdvice(file),Report);
                if(Driver.IsMatch(file)) return Say("driver","The graphics driver stopped the game.","Windows names the driver's file "+file+" as the place of the failure.",DriverBack,Report);
                return Fault(new CrashScan { Module=file },c.Event.Code,mods);
            }
            if(c.Event!=null || code==unchecked((int)0xCFFFFFFF)) {
                bool memory=!c.Detached && Refused(s);
                return Say("frozen","The game stopped answering and was closed.",memory ? "Windows had refused the game more memory just before." : null,memory ? MemoryAdvice : Again);
            }

            // ---- only the code is left
            // Liveleek was not there at the end, and there is no sign of a crash: the player may simply
            // have closed the game, so nothing is said. A code that no normal end gives is a sign.
            if(c.Detached && code!=unchecked((int)0x887A0005) && !(code!=null && Bad((uint)code.Value))) return s.NoUnwind || c.Entry!=null && c.Entry.NoUnwind ? Say("panic","Liveleek's own code failed, and the game was closed.",null,Report) : null;
            if(code==null) return null;
            if(s.Error!=null && !s.Picture) return Say("start","The game could not start.","Liveleek says: "+s.Error,Again,mods);
            // A log kept without ordinary lines (LARP_LOG) does not show a close either.
            if(code is 1 or -1 && (c.Quiet || !s.Info && s.Problem==null && s.Lines>2)) return null;
            if(s.Panic!=null || s.NoUnwind || code==101) return Say("panic","Liveleek's own code failed, and the game was closed.",s.Panic==null ? null : "It says: "+s.Panic,Report);
            uint raw=(uint)code.Value;
            switch(raw) {
                case 0x887A0005: return Say("layer","The graphics part of Liveleek could not go on, and the game was closed.","The graphics card may have been lost. The log does not say more.",DriverUpdate,diagnose);
                case 0xC0000409: return Say("safety","The game was stopped by a safety check in one of its files.",null,Again,mods);
                case 0xC0000135: case 0xC000007B: case 0xC0000142: case 0xC0000139: return Say("start","The game could not start.","Windows could not load one of the files it needs.","Install Liveleek again over this one. Your saves stay.",mods);
                case 2: if(!s.Picture) return Say("start","The game could not start.","Liveleek refused the options it was started with.","Look at the variables you changed on Settings, Advanced.",Report); break;
                case 1: case 0xFFFFFFFF: case 0x40010004: case 0xC000013A:
                    if(s.Exits==code) break;
                    return early ? Say("start","The game ended while it was starting, before the first picture.",null,Again,mods) :
                        Say("ended","The game was ended from outside, or it stopped answering.","It looks like this when Task Manager or another program ends it. What ended it is not known.","If the game stood still before that, write it in the report.");
            }
            if(Bad(raw)) return Fault(s,raw,mods);
            if(s.Exits!=null && s.Exits!=0) return Say("own","The game closed by itself, with error number "+s.Exits+".",null,Again,mods);
            return early ? Say("start","The game ended while it was starting, before the first picture.",null,Again,mods) : Say("unknown","The game closed unexpectedly.",null,Again,mods);
        }

        static CrashVerdict Fault(CrashScan s,uint code,string mods) {
            string module=s.Module ?? ""; bool game=module.StartsWith("larp-image-",StringComparison.OrdinalIgnoreCase);
            // Known only for the one build of the game these two places were found in.
            if(game && Has(module,CrashScan.GameBuild) && s.Offset is "0x23cf683" or "0x2215c35" && Has(s.Detail ?? "","write 0x0"))
                return Say("watchdog","The game stood still for 30 seconds and ended itself.","This is the game's own guard against standing still. What it waited for is not known.","Start the game again. What it had already prepared is kept.",Report);
            if(code==0x80000003) return Say("assert","The game found an error in itself and stopped.",null,mods,Report);
            if(code==0xE06D7363) return Say("cpp","The game ended on an error it did not handle.",String.IsNullOrEmpty(s.Detail) ? null : "It says: "+s.Detail,mods,Report);
            string how=code==0xC0000005 ? " It used memory that is not there." : code==0xC00000FD ? " It ran out of stack." : code==0xC0000374 ? " Its memory was damaged." : "";
            if(module.StartsWith("larp",StringComparison.OrdinalIgnoreCase) && !game) return Say("liveleek","Liveleek's own code crashed, and the game was closed."+how,null,Report);
            if(Dlss.IsMatch(module)) return Say("dlss","The game crashed inside DLSS ("+module+")."+how,"The place is known, the cause is not.",DlssAdvice(module),Report);
            if(Driver.IsMatch(module)) return Say("driver","The game crashed inside the graphics driver ("+module+")."+how,"The place is known, the cause is not.",DriverBack,Report);
            if(module.Length>0 && !game && !Windows.IsMatch(module)) return Say("file","The game crashed inside the file "+module+"."+how,"The place is known, the cause is not.",mods==null ? null : "If this file belongs to a mod, switch that mod off and try again.",Report);
            return Say("crash","The game crashed."+how,null,mods,Report);
        }
    }

    /// Takes out what is nobody's business. The report is put together from known kinds of lines
    /// first, and every piece of it passes through here.
    internal sealed class CrashCleaner {
        const RegexOptions Loose=RegexOptions.CultureInvariant|RegexOptions.IgnoreCase;
        static Regex R(string pattern,RegexOptions how=Loose) { return new Regex(pattern,how,TimeSpan.FromSeconds(2)); }
        readonly List<Regex> names=new List<Regex>();
        /// Account names that say nothing of a person: words of the report and the log themselves, and
        /// common English words, which would be taken out of every sentence.
        static readonly HashSet<string> Common=new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "the","and","game","games","gamer","player","user","users","admin","administrator","owner","home","windows","microsoft","default","public","guest","workgroup","liveleek","larp","card","driver","graphics","error","warn","log","text","report","name","path" };
        const string CommonWords="link email removed address id number windows event report game run ran start started end ended stop stopped close closed crash crashed file files folder read write list "+
            "line lines frame frames shader shaders queue memory device lost hung reset video texture textures buffer heap page pager pipeline thread host title module code error "+
            "errors warning info debug trace build version release master main system service local remote server client desktop laptop pc computer work office school room test tester "+
            "testing temp asus acer dell lenovo msi a i an as at be by do go he if in is it me my no of on or so to up us we all any are ask bad big but can day did few for get got "+
            "had has her him his how its let man may men new nor not now off old one our out own per put say see set she six sun ten the too top try two use was way who why yes yet "+
            "you able also back been best body both call came card case come data does done down draw each even ever fast find five four free from full gave give goes good half hand "+
            "hard have head help here high hold home hour idea into join just keep kept kind know last late left less life like live long look made make many mark mean more most move "+
            "much must near need next nine none once only open over part past plan play rest right same save seen send seven show side size slow some soon such sure take tell than "+
            "that them then they this time told took true turn type upon used very wait want week well went were what when will wish with word year your about above after again "+
            "against along always another answer asked because before being below better between black blue brown cannot chance change changed check clear could different during early "+
            "eight enough every first found great group however large later learn level light little looks maybe might nothing never night often order other place point power quick "+
            "quiet ray red respond second seems shall short should small something sound still stream table their there these thing think third those three through today together "+
            "tomorrow under until using value water where which while white whole whose within without wood world would wrong yellow max min";
        static CrashCleaner() { Common.UnionWith(CommonWords.Split(' ',StringSplitOptions.RemoveEmptyEntries)); }

        internal CrashCleaner(IEnumerable<string> known=null) {
            foreach(string name in (known ?? new string[0]).Where(n=>n!=null).Select(n=>Whole(CrashScan.Plain(n)).Trim()).Where(n=>n.Length>=2 && !Common.Contains(n)).Distinct(StringComparer.OrdinalIgnoreCase).OrderByDescending(n=>n.Length))
                names.Add(R(Name(name)));
        }
        /// A letter and its accent as one character: both ways of writing it are the same name.
        static string Whole(string text) { return text.IsNormalized(NormalizationForm.FormC) ? text : text.Normalize(NormalizationForm.FormC); }
        /// A name is also found joined (JaneDoe, jane_doe, janed42, janedPC). A short one only where
        /// it is a word, or `Ann` would be taken out of `channel`.
        static string Name(string name) {
            var parts=name.Split(new[]{ ' ','.','_','-' },StringSplitOptions.RemoveEmptyEntries); if(parts.Length==0) return Regex.Escape(name);
            string joined=String.Join(@"[\s._-]*",parts.Select(Regex.Escape));
            if(name.Count(Char.IsLetterOrDigit)>=5 && name.Any(Char.IsLetter)) return joined;
            return @"(?<![\p{L}\p{N}])"+joined+@"(?:\d{0,6}(?![\p{L}\p{N}])|(?<=(?-i:\p{Ll}))(?=(?-i:\p{Lu})))";
        }
        // A path ends at a mark no path can hold, at the next ` field=`, or at the line's end. Words
        // behind it are lost with it: a folder's name can hold blanks, commas and brackets.
        const string Rest=@"(?:(?!\s+[A-Za-z_][\w.]*=)[^""<>|*?\r\n`])*";
        static readonly Regex Paths=R(@"(?<![A-Za-z0-9])[A-Za-z]:[\\/]"+Rest+@"|%[A-Za-z_()0-9]+%[\\/]"+Rest+@"|(?<![\w.~])~[\\/]"+Rest+@"|[^\s""'=(\[{<>|:]*\\"+Rest+
            @"|(?<![\w.:/])/{1,2}(?:home|users|mnt|media|root|run|tmp|var|opt|volumes|private)/"+Rest+@"|(?<![\w/.-])(?:saves|profiles|mods|logs|users|home)/"+Rest+@"|(?<![\w:/])//[\w.$-]+/"+Rest+
            @"|(?<![\w.:/<])/(?=[^\s/]*\p{L})[^\s/""'<>|*?]+/"+Rest+@"|(?<![\w.])\.{1,2}/"+Rest+@"|(?<![\w/.-])(?:cache|data|config|games?|title|dumps?|temp|tmp|bin|desktop|documents|downloads|pictures|onedrive|appdata|steamapps|xboxgames)/[^/\r\n""<>|*?=]{1,60}/"+Rest);
        // Any other a/b/c: a path if a part of it looks like a name. `0/0/0` and `BC1/BC7/R8` stay.
        static readonly Regex Slashes=R(@"(?<![\w/.\\:-])[\w.$~-]+(?:/[^\s/""'<>|*?(),;=]+){2,}");
        static readonly Regex NameLike=R(@"(?:^|/)(?=[^/]*\p{Lu})(?:[^/]*\p{Ll}|[^/]{6})|[^\x00-\x7f]",RegexOptions.CultureInvariant);
        static readonly Regex Source=R(@"^[\w./-]+\.rs(?::\d+){0,2}:?$",RegexOptions.CultureInvariant);
        static string Slashed(Match m) { return Source.IsMatch(m.Value) || !NameLike.IsMatch(m.Value) ? m.Value : "<path>"; }
        static readonly Regex FileName=R(@"^([\w.+-]{1,60}\.(?:dll|exe|asi|dxil|sys|rs))(?=$|[\s'):,;.])(.*)$",Loose|RegexOptions.Singleline);
        static readonly Regex Link=R(@"\b[a-z][a-z0-9+.-]{1,20}://[^\s""'<>)\]]*|\bwww\.[^\s""'<>)\]]+");
        static readonly Regex Mail=R(@"[\p{L}\p{N}._%+'-]+@[\p{L}\p{N}-]+(?:\.[\p{L}\p{N}-]+)*");
        static readonly Regex V4=R(@"(?<![\d.]|\bv)(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)(?::\d{1,5})?(?!\d|\.\d)");
        static readonly Regex V6=R(@"(?<![\w:.])(?=[0-9a-f:]*::|(?:[0-9a-f]{1,4}:){7})[0-9a-f]{0,4}(?::[0-9a-f]{0,4}){2,8}(?:%\w+)?(?:/\d{1,3})?(?![\w:])");
        static readonly Regex Mac=R(@"(?<![\w:-])[0-9a-f]{2}(?:[:-][0-9a-f]{2}){5}(?![\w:-])");
        static readonly Regex Host=R(@"\b[\w-]+(?:\.[\w-]+)*\.(?:local|lan|home|internal|localdomain|ts\.net)\b");
        static readonly Regex Bearer=R(@"\b(bearer|basic|digest)\s+[A-Za-z0-9._~+/=-]{6,}");
        // `name=value` and `"name": "value"`: a value without quotes goes on to the next field.
        static readonly Regex Secret=R(@"([\w.-]*(?:passw(?:or)?d|pwd|secret|token|api[_-]?key|private[_-]?key|authorization|auth|cookie|session[_-]?id|credential|licen[cs]e|serial|uuid|guid|xuid|gamer[_-]?tag|user|player|display[ _-]?name|account|computer|machine|host[ _-]?name|save[ _-]?name|e-?mail|xbox\.id|device[_-]?id|console[_-]?id)(?:[ _-]?(?:id|no|key|number|name|value))?s?[""']?\s*[=:]\s*)(?:""[^""\r\n]*""?|'[^'\r\n]*'?|(?:(?!\s+[A-Za-z_][\w.]*=)[^\r\n,;}])+)");
        // The same without a sign between: `password hunter2`, `gamertag Zanzibar Seven`.
        const string Said=@"\s+(?:(?:is|was)\s+)?(?!(?:is|was|has|for|of|in|to|not|and|or|the|a|an|wrong|missing|required|needed|could|cannot|can|must)\b)";
        static readonly Regex SaidSecret=R(@"\b(passw(?:or)?d|passphrase|pwd|secret|token|api[ _-]?key|license[ _-]?key)"+Said+@"[^\s,;]+");
        static readonly Regex SaidName=R(@"\b(gamer[ _-]?tag|nick[ _-]?name|xuid|(?:player|user|display|account|computer|machine|host|save)[ _-]?name|serial(?:[ _-]?(?:number|no))?)"+Said+@"(?:(?!\s+[A-Za-z_][\w.]*=)[^\r\n,;}])+");
        static readonly Regex Keys=R(@"\b(?:gh[opsur]_|github_pat_|glpat-|sk-|pk_|xox[a-z]-|AKIA|ASIA|AIza|eyJ|ya29\.|flx_|mfa\.)[\w./+=-]{6,}",RegexOptions.CultureInvariant);
        static readonly Regex Guid=R(@"\{?\b[0-9a-f]{8}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{12}\b\}?");
        static readonly Regex Sid=R(@"\bS-1-\d+(?:-\d+){1,14}\b");
        static readonly Regex LongHex=R(@"(?<!\w)(?:0x)?[0-9a-f]{24,}(?!\w)");
        static readonly Regex LongText=R(@"(?<![\w+/=-])(?=[\w+/=-]*\d)(?=[\w+/=-]*[A-Za-z])[\w+/=-]{36,}");
        static readonly Regex LongNumber=R(@"(?<![\w.])\d{12,}(?!\w)");
        static readonly Regex Escaped=R("%[0-9a-f]{2}");

        static string Shorter(Match m) {
            string text=m.Value; int at=text.TrimEnd().TrimEnd('\\','/').LastIndexOfAny(new[]{'\\','/'});
            // Program files keep their name and what was said of them; anything else goes whole.
            var file=FileName.Match(at<0 ? "" : text.Substring(at+1));
            return file.Success ? file.Groups[1].Value+file.Groups[2].Value : "<path>"+(text.TrimEnd().EndsWith(')') ? ")" : "");
        }
        internal string Clean(string text) {
            if(String.IsNullOrEmpty(text)) return "";
            text=Whole(CrashScan.Plain(text));
            try {
                // Written as a web address writes them (%5C, %20), names would slip by.
                for(int n=0;n<3 && Escaped.IsMatch(text);n++) text=Whole(CrashScan.Plain(Uri.UnescapeDataString(text)));
                text=Paths.Replace(text,Shorter);
                text=Secret.Replace(text,"$1<removed>"); text=SaidSecret.Replace(text,"$1 <removed>"); text=SaidName.Replace(text,"$1 <removed>");
                text=Link.Replace(text,"<link>"); text=Mail.Replace(text,"<email>"); text=Slashes.Replace(text,Slashed);
                text=Bearer.Replace(text,"$1 <removed>"); text=Keys.Replace(text,"<removed>");
                text=Guid.Replace(text,"<id>"); text=Sid.Replace(text,"<id>");
                text=Mac.Replace(text,"<address>"); text=V4.Replace(text,"<address>"); text=V6.Replace(text,"<address>"); text=Host.Replace(text,"<address>");
                text=LongHex.Replace(text,"<id>"); text=LongText.Replace(text,"<removed>"); text=LongNumber.Replace(text,"<number>");
                foreach(var name in names) text=name.Replace(text,"<name>");
                return text;
            } catch(RegexMatchTimeoutException) { return "(a line was left out)"; }   // rather nothing than something not looked at
        }
        /// For a line of the log inside a code block: nothing in it can end the block.
        internal string Line(string text,int most) { return CrashScan.Cut(Clean(text).Replace('`','\'').TrimEnd(),most); }
        /// For words in the text itself: no marks that make a mention, a link or a heading.
        internal string Words(string text,int most) {
            text=Regex.Replace(Clean(text),"<(path|name|link|email|removed|address|id|number)>","($1)");
            return CrashScan.Cut(Regex.Replace(Regex.Replace(text,@"[<>\[\]|*`#@~\\]",""),@"\s+"," ").Trim(),most);
        }
    }

    /// The facts around a run, ready to be shown.
    internal sealed class CrashFacts {
        internal string Version="", Card="", Processor="", Ram="", Windows="", Ran="", Build="", File="";
        internal bool Benchmark, ModsOn;
        internal List<string> Settings=new List<string>(), Mods=new List<string>();
    }

    internal static class CrashText {
        /// The page carries what is written behind these two from one form to the other (index.html).
        internal const string Where="**Where in the game, and what I was doing:**", Again="**Can it be repeated:**", FillIn="(please fill in)";
        static string Or(string text) { return String.IsNullOrWhiteSpace(text) ? "not known" : text; }
        /// As many as fit, then how many more there are.
        static string List(List<string> items,int most,string none) {
            if(items.Count==0) return none;
            var text=new StringBuilder(); int n=0;
            foreach(string item in items) {
                if(n>0 && text.Length+item.Length+2>most-14) break;
                text.Append(n==0 ? "" : ", ").Append(CrashScan.Cut(item,most-14)); n++;
            }
            return n<items.Count ? text+" and "+(items.Count-n)+" more" : text.ToString();
        }
        /// The crash's own lines and, before them, the last useful ones.
        internal static List<string> Log(CrashCase c,CrashCleaner clean,int notes,int width) {
            var log=c.Log; var crash=log.Crash<0 && c.Entry!=null ? c.Entry : log; var lines=new List<string>();
            lines.AddRange(log.Notes(notes));
            if(log.RefusedLine!=null && (log.MemoryBefore || log.PageFileBefore) && !lines.Any(l=>l.EndsWith(log.RefusedLine,StringComparison.Ordinal))) lines.Insert(0,log.RefusedLine);
            if(log.FpsLine!=null) lines.Add(log.FpsLine);
            if(log.MemoryLine!=null) lines.Add(log.MemoryLine);
            lines.AddRange(crash.Block);
            if(crash.Panic!=null && crash.Exception==null && !crash.Gpu) lines.Add(crash.Panic);
            if(log.Error!=null) lines.Add("Error: "+log.Error);
            if(c.Event!=null) lines.Add("Windows event log: "+(c.Event.Hang ? "the game stopped answering" : "failure in "+(String.IsNullOrEmpty(c.Event.Module) ? "an unknown file" : c.Event.Module)+", code 0x"+c.Event.Code.ToString("X8",CultureInfo.InvariantCulture)));
            if(log.Problem!=null) lines.Add("("+log.Problem+")");
            return lines.Select(l=>clean.Line(l,width)).Where(l=>l.Trim().Length>0).ToList();
        }
        static string Code(CrashCase c) { return c.Code==null || c.Log.Relaunched ? "not seen" : CrashJudge.Hex(c.Code.Value); }

        /// For GitHub, in Markdown.
        internal static string Full(CrashCase c,CrashVerdict v,CrashFacts f,CrashCleaner clean) {
            var t=new StringBuilder();
            t.Append("### Liveleek crash report\n\n**What happened:** ").Append(clean.Words(v.What,300)).Append(f.Benchmark ? " It was a benchmark run." : "")
                .Append("\n**Likely reason:** ").Append(clean.Words(v.Told,500)).Append("\n**Exit code:** ").Append(Code(c)).Append("\n\n");
            t.Append(Where).Append(' ').Append(FillIn).Append("\n\n").Append(Again).Append(' ').Append(FillIn).Append("\n\n");
            void Fact(string name,string text) { t.Append("- **").Append(name).Append(":** ").Append(text).Append('\n'); }
            Fact("Liveleek",Or(f.Version)); Fact("Graphics card",Or(f.Card)); Fact("Processor",Or(f.Processor)); Fact("RAM",Or(f.Ram)); Fact("Windows",Or(f.Windows));
            Fact("Settings I changed",List(f.Settings,1500,"none")); Fact("Mods",f.ModsOn ? List(f.Mods,800,"on, none found") : "off"); Fact("The game ran for",Or(f.Ran));
            if(f.Build.Length>0) Fact("Game build",f.Build);
            t.Append("\n**Log:**\n```text\n").Append(String.Join("\n",Log(c,clean,12,300))).Append("\n```\n");
            return t.ToString();
        }
        /// For a chat message: the same, shorter, with room left for the player's own words.
        internal static string Short(CrashCase c,CrashVerdict v,CrashFacts f,CrashCleaner clean,int limit) {
            var t=new StringBuilder();
            t.Append("**Liveleek crash report**\n**What happened:** ").Append(clean.Words(v.What,160)).Append(f.Benchmark ? " (benchmark)" : "").Append("\n**Likely reason:** ").Append(clean.Words(v.Told,330))
                .Append("\n**Exit code:** ").Append(Code(c)).Append('\n').Append(Where).Append(' ').Append(FillIn).Append('\n').Append(Again).Append(' ').Append(FillIn).Append('\n');
            t.Append("**PC:** ").Append(CrashScan.Cut(String.Join("; ",new[]{ Or(f.Card),Or(f.Processor),"RAM "+Or(f.Ram),Or(f.Windows) }),260)).Append('\n');
            t.Append("**Liveleek:** ").Append(CrashScan.Cut(Or(f.Version),40)).Append(", the game ran for ").Append(CrashScan.Cut(Or(f.Ran),60)).Append('\n');
            t.Append("**Settings I changed:** ").Append(List(f.Settings,220,"none")).Append("\n**Mods:** ").Append(f.ModsOn ? List(f.Mods,120,"on, none found") : "off").Append('\n');
            if(f.File.Length>0) t.Append("The full report is in the file ").Append(f.File).Append(".\n");
            const string open="```text\n", close="```";
            int room=limit-200-t.Length-open.Length-close.Length;
            // The crash's own lines first, then the newest before them; shown in the order they came.
            var crash=Log(c,clean,0,170); var before=c.Log.Notes(4).Select(l=>clean.Line(l,130)).ToList();
            var kept=new SortedSet<int>();
            foreach(int i in Enumerable.Range(0,crash.Count).OrderBy(i=>crash[i].TrimStart().StartsWith('#') ? 1 : 0)) {
                if(crash[i].Length+1>room) { if(crash[i].TrimStart().StartsWith('#')) break; continue; }
                kept.Add(i); room-=crash[i].Length+1;
            }
            var lines=kept.Select(i=>crash[i]).ToList();
            for(int i=before.Count-1;i>=0 && before[i].Length+1<=room;i--) { lines.Insert(0,before[i]); room-=before[i].Length+1; }
            if(lines.Count>0) t.Append(open).Append(String.Join("\n",lines)).Append('\n').Append(close);
            return t.ToString();
        }
    }
}
