using System;
using System.Collections.Generic;
using System.Linq;
using System.Text.RegularExpressions;

namespace Liveleek {
    /// What a mod's own page says about another one.
    internal sealed class ModSaid {
        /// The other mod's id, or ModNeeds.ViceHook, which no list has.
        internal string Id;
        /// "need": it says it does not work without. "maybe": it names it, for some of its uses or
        /// in words this cannot tell apart. "conflict": it says not to use the two together.
        internal string Kind;
        /// The lowest version it asks for, when it names one; else null.
        internal string Least;
        /// The author's sentence, as proof.
        internal string Words;
    }

    /// Reads requirements out of mod descriptions. The files of a mod say what loads it
    /// (ModLayout.FindNeeds); only its author's words say that a menu page needs Kerosene, or
    /// which VISE is new enough.
    ///
    /// A wrong "need" installs something nobody asked for, so the doubtful is "maybe": shown, never
    /// installed by itself. Written against all 381 descriptions PortWatch had on 26 Dec 2026, where
    /// a plain word search reads "no VISE required" and "requires no VISE" as needs.
    internal static class ModNeeds {
        internal const string ViceHook="vicehook";
        const RegexOptions Any=RegexOptions.IgnoreCase|RegexOptions.CultureInvariant;
        static readonly TimeSpan Most=TimeSpan.FromMilliseconds(500);
        static Regex Rx(string pattern,RegexOptions more=RegexOptions.None) { return new Regex(pattern,Any|more,Most); }

        const string None=@"(?:no|not|without|never|don'?t|doesn'?t|does not|do not|isn'?t|aren'?t|no longer|nor|zero)";
        static readonly Regex Want=Rx(@"\b(requires?|required|requirements?|prerequisites?|needs?|needed|depends? (?:up)?on|dependenc(?:y|ies)|must have|have to have|you(?:'ll| will) need)\b"),
            Heading=Rx(@"^\W*(?:\d+\.?\s*)?(requirements?|prerequisites?|dependenc(?:y|ies)|what you need|you need|needs)\b|\bis required\b"),
            // Another reason to name a mod than needing it.
            Aside=Rx(@"\b(credits?|crediting|forked|thanks|inspired|also by|see|alongside|comes? with|include[sd]?|bundled|ships? with|built[- ]in|automatically|grabs)\b"),
            Soft=Rx(@"\b(optional(?:ly)?|recommended for|if you|only if|only when|unless|works with|either|alternatively|for the best|headers?|to build|build from source|compil\w+|SDK|if it has to|when a mod)\b"),
            Clash=Rx(@"\b(?:incompatible with|conflicts? with|not compatible with|(?:do not|don'?t|never|cannot|can'?t|must not) (?:use|run|install|be used|be run|combine)\b.*\b(?:with|together|alongside))\b"),
            Choice=Rx(@"\bor\b(?!\s+(?:newer|later|above|higher|up|any higher)\b)|\w\W* / \W*\w"),
            Lines=Rx(@"^\s*#{1,6}\s*(.+)$|^\s*\*\*([^*]{3,40})\*\*:?\s*$"),
            Ends=new Regex(@"(?<=[.!?;])\s+(?=[A-Z*\[`])",RegexOptions.CultureInvariant,Most),
            Parts=Rx(@"\s*(?:;|,\s+(?:but|and it|which|so)\b|\.\s|\s\(|\)\s?|:\*\*|\s[—–]\s)\s*"),
            Links=Rx(@"(?:github|gitlab)\.com/([\w.-]+/[\w.-]+?)(?=[/)\s#?]|\.git\b|$)"),
            Code=Rx(@"```.*?```|<[^>]+>|!\[[^\]]*\]\([^)]*\)",RegexOptions.Singleline);

        /// The names and pages a description can mean, made once for a list.
        internal sealed class Index {
            internal readonly Dictionary<string,string> Names=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase), Repos=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
            internal readonly Regex Named;
            internal Index(IEnumerable<CatalogMod> mods) {
                var twice=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach(var mod in mods) {
                    Repos[mod.Repo]=mod.Id; string name=mod.Name.Trim();
                    // A short name is too often an ordinary word, and one two mods share names neither.
                    if(name.Length>=5 && !Names.TryAdd(name,mod.Id)) twice.Add(name);
                }
                foreach(string name in twice) Names.Remove(name);
                foreach(string name in new[]{"VISE","VI Script Extender"}) Names[name]=ModLayout.Vise;
                foreach(string name in new[]{"ViceHook","Vice Hook"}) Names[name]=ViceHook;
                Names["ReShade"]=ModLayout.ReShade; Repos["letilav0/VISE"]=ModLayout.Vise;
                Named=Rx(@"(?<![\w/.-])("+String.Join("|",Names.Keys.OrderByDescending(x=>x.Length).Select(Regex.Escape))+@")(?![\w-])");
            }
        }

        static bool Refused(string part,string name) {
            string n=Regex.Escape(name);
            return Regex.IsMatch(part,@"\b"+None+@"\b[^.;:]{0,28}"+n,Any,Most) || Regex.IsMatch(part,n+@"[^.;:]{0,30}\b"+None+@"\b[^.;:]{0,18}\b(?:need|requir|necess)",Any,Most);
        }
        /// "0.9.7" of "VISE 0.9.7 or newer" and "VISE v0.9.7+". A version that was only tested is no limit.
        static string Least(string words,string name) {
            var m=Regex.Match(words,Regex.Escape(name)+@"(?:\]\([^)]*\))?[`*\s(]*v?(\d+(?:\.\d+){1,3})[`*)\]]*(?:\([^)]*\))?[`*)\s]*(?:\+|,?\s*(?:or|and)\s+(?:newer|later|above|higher|up)\b)",Any,Most);
            return m.Success ? m.Groups[1].Value : null;
        }

        internal static List<ModSaid> Read(CatalogMod mod,Index index) {
            var said=new List<(string Id,string Kind,string Least,string Words)>();
            try {
                foreach(string text in new[]{ mod.Description+"\n"+mod.Lead, mod.Body }) Read(mod,index,text.Length>60000 ? text.Substring(0,60000) : text,said);
            } catch(RegexMatchTimeoutException) { } // What was read so far still holds.
            var result=new List<ModSaid>();
            foreach(var one in said.GroupBy(x=>x.Id)) {
                bool need=one.Any(x=>x.Kind=="need"), not=one.Any(x=>x.Kind=="not"), clash=one.Any(x=>x.Kind=="conflict");
                // Needed here and not there: two editions, or a newer one that no longer does.
                string kind=need && !not && !clash ? "need" : clash && !need ? "conflict" : need || one.Any(x=>x.Kind=="maybe") && !not ? "maybe" : null;
                if(kind==null) continue;
                var proof=one.First(x=>x.Kind==kind || kind=="maybe" && x.Kind=="need");
                string words=Regex.Replace(Regex.Replace(proof.Words,@"\[([^\]]*)\]\([^)]*\)","$1",RegexOptions.None,Most),@"[*`|]+|\s+"," ",RegexOptions.None,Most); words=Regex.Replace(words," {2,}"," ").Trim();
                result.Add(new ModSaid { Id=one.Key, Kind=kind, Least=kind=="need" ? one.Where(x=>x.Kind=="need").Select(x=>x.Least).FirstOrDefault(x=>x!=null) : null, Words=words.Length>200 ? words.Substring(0,200)+"…" : words });
            }
            return result;
        }
        static void Read(CatalogMod mod,Index index,string text,List<(string,string,string,string)> said) {
            string heading="";
            foreach(string line in Code.Replace(text.Replace("\r",""),x=>x.Value.StartsWith("```",StringComparison.Ordinal)?" ":"").Split('\n')) {
                var h=Lines.Match(line); if(h.Success) { heading=(h.Groups[1].Success ? h.Groups[1] : h.Groups[2]).Value.Trim(); continue; }
                bool under=Heading.IsMatch(heading);
                foreach(string raw in Ends.Split(line.Trim(' ','-','*','|','>','\t'))) {
                    string words=raw.Trim(); bool first=true;
                    foreach(string part in Parts.Split(words)) {
                        if(part.Length==0) continue;
                        bool opens=first; first=false;
                        var named=index.Named.Matches(part).Select(x=>(Name:x.Value,Id:index.Names[x.Value])).Where(x=>x.Id!=mod.Id).GroupBy(x=>x.Id).Select(x=>x.First()).ToList();
                        if(named.Count==0) continue;
                        var linked=Links.Matches(part).Select(x=>index.Repos.TryGetValue(x.Groups[1].Value,out string id) ? id : null).ToHashSet();
                        bool want=Want.IsMatch(part), clash=Clash.IsMatch(part);
                        foreach(var x in named) {
                            string kind;
                            if(clash) kind="conflict";
                            else if(Refused(part,x.Name)) kind="not";
                            else if(!want && !under) continue;
                            else if(Aside.IsMatch(part) && !want || Aside.IsMatch(words) && x.Id!=ModLayout.Vise && x.Id!=ViceHook && !want) continue;
                            else if(Soft.IsMatch(part)) kind="maybe";
                            // What most mods run on is named in every way. Any other mod only counts
                            // straight after the word, or where it opens a line of the requirements.
                            else if(x.Id==ModLayout.Vise || x.Id==ViceHook) kind="need";
                            else if(want && Regex.IsMatch(part,@"(?:requires?|needs?|depends? on|must have|required?:)[\s*:\[`]{0,6}(?:the\s+)?(?:\w+\s+(?:and|&)\s+)?"+Regex.Escape(x.Name),Any,Most)) kind="need";
                            else if(under && (linked.Contains(x.Id) || opens && Regex.IsMatch(part,@"^\W*"+Regex.Escape(x.Name),Any,Most))) kind="need";
                            else kind="maybe";
                            // "VISE or Kerosene", "VISE or any ASI loader": one of them, so none for certain.
                            if(kind=="need" && Choice.IsMatch(part)) kind="maybe";
                            said.Add((x.Id,kind,Least(words,x.Name),words));
                        }
                    }
                }
            }
        }
    }
}
