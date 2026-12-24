using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Windows.Forms;

namespace Liveleek {
    /// What changed in each public version (1.3.59): Resources/versions.md, newest first. It is inside
    /// the launcher, so it is there without a network, and the page has it from its start: the state
    /// sent to it again and again carries only which notes are new.
    internal static class News {
        internal sealed class Entry { public string version, date, lead; public bool pre; public List<string> points=new List<string>(); }

        /// "# version | yyyy-mm-dd[ | pre-release]", one line about all of it, then "- " lines.
        internal static List<Entry> Read(string text) {
            var list=new List<Entry>(); Entry now=null;
            foreach(string raw in text.TrimStart('\uFEFF').Split('\n')) {
                string line=raw.Trim();
                if(line.Length==0) continue;
                if(line.StartsWith("# ")) {
                    var parts=line.Substring(2).Split('|').Select(x=>x.Trim()).ToArray();
                    if(parts.Length<2 || !AutoUpdate.Proper(parts[0]) || !DateTime.TryParseExact(parts[1],"yyyy-MM-dd",System.Globalization.CultureInfo.InvariantCulture,System.Globalization.DateTimeStyles.None,out _))
                        throw new FormatException("versions.md: "+line);
                    list.Add(now=new Entry { version=parts[0], date=parts[1], pre=parts.Length>2 && parts[2]=="pre-release" });
                }
                else if(now==null) throw new FormatException("versions.md: text before the first version.");
                else if(line.StartsWith("- ")) now.points.Add(line.Substring(2));
                else if(now.lead==null && now.points.Count==0) now.lead=line;
                else throw new FormatException("versions.md: "+line);
            }
            return list;
        }
        static List<Entry> all;
        /// Never a reason not to start: without its notes the launcher works all the same.
        internal static List<Entry> All { get { if(all==null) try { all=Read(Encoding.UTF8.GetString(WebHost.Bytes("Liveleek.Versions"))); } catch(Exception) { all=new List<Entry>(); } return all; } }

        /// Whether the notes of `have` are to be opened: once, after an update. Up to 1.3.58 nothing
        /// remembered a version (`seen` empty). Not on a first start, and not after going back.
        internal static bool Due(string seen,string have,bool first) {
            return !first && All.Any(e=>e.version==have) && (String.IsNullOrEmpty(seen) || AutoUpdate.Newer(have,seen));
        }
        /// The release on GitHub, for a version of the list or the one that was found; null for any other.
        internal static string Page(string version) {
            var found=AutoUpdate.Found;
            if(found!=null && found.Version==version) return AutoUpdate.NotesPage(found);
            if(!All.Any(e=>e.version==version)) return null;
            return "https://github.com/"+AutoUpdate.Repository+"/releases/tag/"+(version=="1.2.85.koala" ? "release" : version);   // the first one's tag
        }
        /// The notes of a version that is only on GitHub, in the same short form: its first sentence and its
        /// points up to what is known, measured or to be done for the installation.
        internal static Entry Of(AutoUpdate.Release release) {
            string date=release.Date!=null && Regex.IsMatch(release.Date,@"\A\d{4}-\d{2}-\d{2}T") ? release.Date.Substring(0,10) : "";
            var entry=new Entry { version=release.Version, pre=release.Pre, date=date }; bool skip=false;
            foreach(string raw in (release.Notes ?? "").Split('\n')) {
                string line=raw.TrimEnd();
                if(line.StartsWith("#")) { skip=Regex.IsMatch(line,"install|known|verif|measured|download|update",RegexOptions.IgnoreCase) && !line.StartsWith("# "); continue; }
                bool point=line.StartsWith("- ") || line.StartsWith("* ");
                if(skip || line.Length==0 || !point && (entry.lead!=null || entry.points.Count>0 || "|>`-".Contains(line[0]) || line[0]==' ')) continue;
                string text=Regex.Replace(Regex.Replace(point ? line.Substring(2) : line,@"\[([^\]]*)\]\([^)]*\)","$1"),@"\*\*|`","").Trim();
                if(!point) text=Regex.Replace(text,@"\AWindows x64\.\s*","");
                if(text.Length>280) text=text.Substring(0,Math.Max(200,text.LastIndexOf(' ',279)))+"…";
                if(text.Length==0) continue;
                if(!point) entry.lead=text; else if(entry.points.Count<12) entry.points.Add(text);
            }
            return entry;
        }
        internal static string Text(IEnumerable<Entry> entries) {
            return String.Join("\r\n\r\n",entries.Select(e=>e.version+(e.pre?" (pre-release)":"")+"   "+e.date+(e.version==BuildIdentity.Version?"   installed":"")+"\r\n"+e.lead+String.Concat(e.points.Select(p=>"\r\n  •  "+p))));
        }
    }

    internal sealed partial class Launcher {
        /// The page's own half of Updates: what the last check said, with the notes of a newer version.
        object WebNews() {
            var found=AutoUpdate.Found; var notes=found==null ? null : News.Of(found);
            return new { due=News.Due(ui.NewsSeen,BuildIdentity.Version,firstRun), seen=ui.NewsSeen, looked=AutoUpdate.Looked, unready=AutoUpdate.Unready,
                newest=notes==null ? null : new { notes.version, notes.date, notes.lead, notes.pre, notes.points, size=Math.Max(1,found.Size>>20) } };
        }
        void WebNews(JsonElement request) {
            switch(request.GetProperty("action").GetString()) {
                case "seen": WebNewsDone(); break;
                case "check": Apply(()=> {
                    if(Running) throw new InvalidOperationException("Close the game before updating Liveleek.");
                    // Another window may have switched pre-releases off.
                    using(install.Alone(false)) install.Unchanged(profile);
                    AutoUpdate.CheckQuiet(profile);
                    message.Text=AutoUpdate.Unready!=null ? "Liveleek "+AutoUpdate.Unready+" is listed, but its update package is not complete yet." : AutoUpdate.Found==null ? "Liveleek is up to date." : "Liveleek "+AutoUpdate.Found.Version+" is available.";
                }); break;
                case "install": Apply(()=> {
                    if(Running) throw new InvalidOperationException("Close the game before updating Liveleek.");
                    using(install.Alone(false)) install.Unchanged(profile);
                    if(AutoUpdate.Take(DialogOwner,install,profile)) webCloseRequested=true;
                }); break;
                case "page":
                    string version=request.GetProperty("version").GetString(), at=News.Page(version);
                    if(at==null) throw new ArgumentException("Unknown version.");
                    Apply(()=>CrashOpen(at)); break;
                default: throw new ArgumentException("Unknown news action.");
            }
        }
        void WebNewsDone() {
            if(ui.NewsSeen==BuildIdentity.Version) return;
            ui.NewsSeen=BuildIdentity.Version;
            ui.Save(install);
        }
        /// The classic window has no window of its own for it: once after an update it opens on Updates,
        /// where the notes stand.
        internal void ClassicNews(UiState state,bool first) {
            ui=state; firstRun=first;
            if(News.Due(ui.NewsSeen,BuildIdentity.Version,first)) { ShowPage("Updates"); if(message.Text=="Launcher ready.") message.Text="Liveleek is now "+BuildIdentity.Version+". What is new is listed here."; }
            WebNewsDone();
        }
        /// The versions in the classic window; the web page draws its own list under the controls.
        void VersionRow(TableLayoutPanel rows) {
            if(webBackend) return;
            var text=new TextBox { Multiline=true, ReadOnly=true, ScrollBars=ScrollBars.Vertical, Dock=DockStyle.Fill, BackColor=Theme.Input, ForeColor=Theme.Text,
                BorderStyle=BorderStyle.None, Font=Theme.Font(9), Text=News.Text(News.All), AccessibleName="What is new in each version", TabStop=true };
            var frame=new Panel { Height=230, Dock=DockStyle.Fill, Padding=new Padding(10,8,4,8), Margin=new Padding(0,8,0,8), BackColor=Theme.Input };
            frame.Controls.Add(text);
            Row(rows,"Versions",frame);
        }
    }
}
