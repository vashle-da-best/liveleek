using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;

namespace Liveleek {
    /// A profile's last start with its mods: when, and the files that were to be loaded then.
    public sealed class ModSession {
        /// UTC ticks. A log written before belongs to an earlier start and says nothing of this one.
        public long Started { get; set; }
        /// Place in the profile's folder -> the mod it is of.
        public Dictionary<string,string> Files { get; set; }
        public Dictionary<string,string> Names { get; set; }
        public Dictionary<string,string> Versions { get; set; }
    }
    /// What became of one mod: "started", "partly" or "failed", and why.
    internal sealed class ModHealth { internal string State, Why; }

    /// Which mods really ran the last time. The runtime's report covers only the files it loads
    /// itself; VISE and ViceHook load the others and say so in their own logs. A mod is said to have
    /// failed only on what a log or that report states. Where they say nothing, neither does Liveleek.
    internal sealed partial class ModStore {
        string SessionFile(string id) { return Path.Combine(ProfileFolder(id),"session.json"); }
        /// Just before the game starts with this profile.
        internal void Began(ModProfile p) {
            var on=p.Mods.Where(x=>x.Enabled).ToDictionary(x=>x.Id,StringComparer.Ordinal);
            var session=new ModSession { Files=new Dictionary<string,string>(), Names=on.ToDictionary(x=>x.Key,x=>x.Value.Name ?? x.Key), Versions=on.ToDictionary(x=>x.Key,x=>x.Value.Version) };
            foreach(var mod in Placed(p.Id).GroupBy(x=>x.Value.Mod).Where(x=>on.ContainsKey(x.Key))) {
                foreach(var file in mod.Where(x=>Program(x.Key))) session.Files[file.Key]=mod.Key;
                // Some mods have thousands of scripts; those at the top are the ones VISE names. A folder such as .disabled is not loaded.
                foreach(var file in mod.Where(x=>Script(x.Key) && !x.Key.Contains("/.")).OrderBy(x=>x.Key.Count(c=>c=='/')).ThenBy(x=>x.Key,StringComparer.Ordinal).Take(40)) session.Files[file.Key]=mod.Key;
            }
            session.Started=DateTime.UtcNow.Ticks;
            // Only for telling afterwards: it does not stop the start.
            try { Install.Write(SessionFile(p.Id),new JsonCodec().Serialize(session)); } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }
        static bool Program(string place) {
            string ext=ModLayout.Ext(place); int cut=place.LastIndexOf('/');
            return (ext==".asi" || ext==".dll") && (cut<0 || cut==place.IndexOf('/') && (place.StartsWith("mods/",StringComparison.OrdinalIgnoreCase) || place.StartsWith("plugins/",StringComparison.OrdinalIgnoreCase)));
        }
        readonly Dictionary<string,(string Stamp,ModSession Session,Dictionary<string,ModHealth> Found,string Scripts)> health=new Dictionary<string,(string,ModSession,Dictionary<string,ModHealth>,string)>(StringComparer.Ordinal);
        /// By mod, for those that are on now in the version that was played; `scripts`: why VISE
        /// started none at all, or null. Not while the game runs: its logs are half written.
        internal Dictionary<string,ModHealth> Health(ModProfile p,out string scripts) {
            scripts=null; string live=Live(p.Id), report=Path.Combine(live,"load-report.json"), vise=Path.Combine(live,"vise.log"), hook=Path.Combine(live,"mods","ViceHook.log");
            var none=new Dictionary<string,ModHealth>(StringComparer.Ordinal);
            string stamp=Stamp(SessionFile(p.Id))+Stamp(report)+Stamp(vise)+Stamp(hook);
            (string Stamp,ModSession Session,Dictionary<string,ModHealth> Found,string Scripts) have;
            lock(health) health.TryGetValue(p.Id,out have);
            if(have.Stamp!=stamp) {
                have=(stamp,null,none,null);
                try {
                    var session=File.Exists(SessionFile(p.Id)) ? new JsonCodec().Deserialize<ModSession>(File.ReadAllText(SessionFile(p.Id))) : null;
                    if(session?.Files!=null && session.Names!=null && session.Versions!=null) {
                        Func<string,string> written=file=>File.Exists(file) && File.GetLastWriteTimeUtc(file).Ticks>=session.Started ? ReadLog(file) : null;
                        var found=Judge(session,written(report),written(vise),written(hook),out string dead); have=(stamp,session,found,dead);
                    }
                } catch(Exception e) when(ModCatalog.Ordinary(e)) { }
                lock(health) health[p.Id]=have;
            }
            if(have.Session==null) return none;
            var now=p.Mods.Where(x=>x.Enabled && have.Session.Versions.TryGetValue(x.Id,out var v) && v==x.Version).Select(x=>x.Id).ToList();
            var idle=now.Where(id=>id!=ModLayout.Vise && have.Session.Files.Any(f=>f.Value==id && Script(f.Key))).Select(id=>have.Session.Names[id]).ToList();
            if(have.Scripts!=null && idle.Count>0) scripts="VISE started no scripts last time, so "+(idle.Count==1 ? idle[0] : String.Join(", ",idle.Take(idle.Count-1))+" and "+idle.Last())+" did not run, or only in part. "+have.Scripts;
            return have.Found.Where(x=>now.Contains(x.Key)).ToDictionary(x=>x.Key,x=>x.Value,StringComparer.Ordinal);
        }
        /// The start of a log, where loading is, and its end. The mod may still hold it open.
        static string ReadLog(string file) {
            const int head=4<<20, tail=1<<20;
            using(var stream=new FileStream(file,FileMode.Open,FileAccess.Read,FileShare.ReadWrite|FileShare.Delete)) {
                var data=new byte[(int)Math.Min(stream.Length,head)]; int got=stream.ReadAtLeast(data,data.Length,false); string text=Encoding.UTF8.GetString(data,0,got);
                if(stream.Length<=head) return text;
                stream.Position=Math.Max(head,stream.Length-tail); data=new byte[(int)(stream.Length-stream.Position)]; got=stream.ReadAtLeast(data,data.Length,false);
                return text+"\n"+Encoding.UTF8.GetString(data,0,got);
            }
        }
        static readonly Regex Wrong=new Regex(@"(?i)not loaded|not reloaded|unloaded:|failed|faulted|rejected|refused|skipped|switched off|did not load|syntax error|runtime error|handler stopped|over the ",RegexOptions.CultureInvariant);
        static readonly Regex Part=new Regex(@"^\[\w+\] \[(?<mod>[^\]]+)\] (?<what>\d+ of \d+ hooks installed, some features are off)",RegexOptions.CultureInvariant);
        static readonly Regex Listed=new Regex(@"^(\[[^\]]*\])?\s+(?<state>Loaded|Refused|Skipped)  (?<file>.+?\.(asi|dll))(: (it )?(?<why>.*))?$",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant);
        static readonly Regex Slow=new Regex(@"plugin (?<file>.+?) takes (?<ms>[\d.]+) ms a frame",RegexOptions.CultureInvariant);
        static string Bare(string name) { return new string((name??"").Where(Char.IsLetterOrDigit).ToArray()).ToLowerInvariant(); }
        /// A log's line for the player: without its level or time, and not longer than the row holds.
        static string Said(string line) { string text=Regex.Replace(line,@"^\s*(\[[^\]]*\]\s*)+","").Trim(); return (text.Length>200 ? text.Substring(0,200)+"…" : text).TrimEnd('.')+"."; }
        /// The three texts, each null when this start wrote none.
        internal static Dictionary<string,ModHealth> Judge(ModSession session,string report,string vise,string hook,out string scripts) {
            scripts=null; string dead=null;
            var ran=new HashSet<string>(StringComparer.Ordinal); var bad=new Dictionary<string,List<string>>(StringComparer.Ordinal); var part=new Dictionary<string,List<string>>(StringComparer.Ordinal);
            Action<Dictionary<string,List<string>>,string,string> note=(to,mod,why)=>{ if(!to.TryGetValue(mod,out var list)) to[mod]=list=new List<string>(); if(!list.Contains(why) && list.Count<3) list.Add(why); };
            Func<string,IEnumerable<KeyValuePair<string,string>>> under=root=>session.Files.Where(x=>x.Key.StartsWith(root,StringComparison.OrdinalIgnoreCase));
            if(report!=null) using(var doc=System.Text.Json.JsonDocument.Parse(report)) foreach(var f in doc.RootElement.GetProperty("files").EnumerateArray()) {
                string place=f.GetProperty("file").GetString() ?? "", state=f.GetProperty("state").GetString(); if(!session.Files.TryGetValue(place,out string mod)) continue;
                if(state=="loaded") ran.Add(mod);
                else if(state=="failed") {
                    string why=Reason(f.GetProperty("error").GetUInt32()); note(bad,mod,place+": "+why+".");
                    if(mod==ModLayout.Vise && place.IndexOf('/')<0) dead=place+": "+why;
                }
            }
            if(dead!=null) foreach(string mod in under("plugins/").Concat(session.Files.Where(x=>Script(x.Key))).Select(x=>x.Value).Where(x=>x!=ModLayout.Vise).Distinct()) note(bad,mod,"It needs VISE, which did not run ("+dead+").");
            else if(vise!=null) {
                string[] lines=vise.Replace("\r","").Split('\n');
                bool whole=lines.Any(x=>x.Contains("plugin directory load complete:"));
                foreach(var file in under("plugins/").Where(x=>ModLayout.Ext(x.Key)==".asi")) {
                    string quoted="'"+file.Key.Substring(8)+"'";
                    var named=lines.Where(x=>x.Contains(quoted,StringComparison.OrdinalIgnoreCase)).ToList();
                    bool loaded=named.Any(x=>Regex.IsMatch(x,@"loaded (plain )?(package )?(plugin|ASI) '") && !Wrong.IsMatch(x) || x.Contains("provides this plugin")); string wrong=named.FirstOrDefault(x=>Wrong.IsMatch(x) && !x.Contains("provides this plugin"));
                    if(loaded) ran.Add(file.Value);
                    if(wrong!=null) note(loaded ? part : bad,file.Value,"VISE's log: "+Said(wrong));
                    else if(!loaded && whole) note(bad,file.Value,"VISE did not load "+file.Key.Substring(8)+", and its log does not say why.");
                }
                foreach(string line in lines) {
                    var some=Part.Match(line); if(!some.Success) continue;
                    string name=Bare(some.Groups["mod"].Value), mod=session.Names.Where(x=>Bare(x.Value)==name).Select(x=>x.Key).Concat(session.Files.Where(x=>Program(x.Key) && Bare(Path.GetFileNameWithoutExtension(x.Key))==name).Select(x=>x.Value)).FirstOrDefault();
                    if(mod!=null) note(part,mod,some.Groups["what"].Value+".");
                }
                var luau=session.Files.Where(x=>Script(x.Key)).ToList();
                if(luau.Count>0) {
                    if(lines.Any(x=>x.Contains("luau directory watch active"))) foreach(var file in luau) {
                        string name=file.Key.Substring(file.Key.LastIndexOf('/')+1), whole_=@"(?i)(^|[\s'""/\\\[])"+Regex.Escape(name)+@"($|[\s'"":\],)])";
                        string wrong=lines.FirstOrDefault(x=>x.Contains(name,StringComparison.OrdinalIgnoreCase) && Wrong.IsMatch(x) && Regex.IsMatch(x,whole_));
                        if(wrong==null) ran.Add(file.Value); else note(Regex.IsMatch(wrong,"(?i)runtime error|handler stopped") ? part : bad,file.Value,"VISE's log: "+Said(wrong));
                    } else if(whole) {
                        string wrong=lines.FirstOrDefault(x=>x.Contains("luau directory watch skipped") || x.Contains("vise_luau_watch_directory failed") || x.Contains("'vise-luau.asi'") && Wrong.IsMatch(x));
                        scripts=lines.Any(x=>x.Contains("enable_luau_watch=false")) ? "Scripts were switched off in VISE's settings (enable_luau_watch). Liveleek switches them on again at the next start." : wrong!=null ? "VISE's log: "+Said(wrong) : null;
                        if(scripts!=null) foreach(string mod in luau.Select(x=>x.Value).Distinct()) note(bad,mod,"VISE started no scripts.");
                    }
                }
            }
            if(hook!=null && session.Files.ContainsKey("mods/ViceHook.dll")) foreach(string line in hook.Replace("\r","").Split('\n')) {
                var listed=Listed.Match(line); var slow=Slow.Match(line);
                if(listed.Success) {
                    if(!session.Files.TryGetValue("mods/"+listed.Groups["file"].Value,out string mod)) continue;
                    if(listed.Groups["state"].Value=="Loaded") ran.Add(mod); else { string why=listed.Groups["why"].Value.Trim().TrimEnd('.'); note(bad,mod,"ViceHook did not load "+listed.Groups["file"].Value+(why.Length==0 ? "." : ": it "+Said(why))); }
                } else if(slow.Success) { if(session.Files.TryGetValue("mods/"+slow.Groups["file"].Value,out string mod)) note(part,mod,"It took "+slow.Groups["ms"].Value+" ms of a frame, so the game may stutter."); }
                else if(line.Contains(" switched off: ")) foreach(var file in under("mods/").Where(x=>line.Contains("lugin "+x.Key.Substring(5)+" switched off",StringComparison.OrdinalIgnoreCase))) note(part,file.Value,"ViceHook's log: "+Said(line));
            }
            var found=new Dictionary<string,ModHealth>(StringComparer.Ordinal);
            foreach(string mod in ran.Concat(bad.Keys).Concat(part.Keys).Distinct()) {
                var why=(bad.TryGetValue(mod,out var a) ? a : new List<string>()).Concat(part.TryGetValue(mod,out var b) ? b : new List<string>());
                found[mod]=new ModHealth { State=bad.ContainsKey(mod) && !ran.Contains(mod) ? "failed" : bad.ContainsKey(mod) || part.ContainsKey(mod) ? "partly" : "started", Why=String.Join(" ",why) };
            }
            return found;
        }
    }
}
