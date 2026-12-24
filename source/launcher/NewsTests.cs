using System;
using System.Linq;
using System.Net.Http;
using System.Text.Json;

namespace Liveleek {
    /// The notes of each version and the page's half of Updates (1.3.59). No network and no window.
    internal static class NewsTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("What is new: "+message); }
        internal static AutoUpdate.Release Sample() {
            return new AutoUpdate.Release { Version="1.3.99.sample", Date="2027-01-02T03:04:05Z", Size=92L<<20, Notes=
                "# Liveleek 1.3.99\r\n\r\nWindows x64. A **made-up** version with [a link](https://example.com).\r\n\r\n> A quote.\r\n\r\n## Measured\r\n\r\n| a | b |\r\n- not this\r\n\r\n## Faster\r\n\r\n- **First.** With `code` <b>and</b> marks.\r\n  - deeper\r\n- "+
                String.Concat(Enumerable.Repeat("word ",90))+"\r\n\r\n## Installation\r\n\r\n- nor this\r\n" };
        }
        internal static void Rules() {
            var all=News.All;
            // A build cannot go out without its notes.
            Require(all[0].version==BuildIdentity.Version,"versions.md does not begin with "+BuildIdentity.Version);
            Require(all.All(e=>!String.IsNullOrEmpty(e.lead) && e.points.Count>0) && all.Select(e=>e.version).Distinct().Count()==all.Count,"a version without notes, or twice");
            for(int i=1;i<all.Count;i++) Require(AutoUpdate.Newer(all[i-1].version,all[i].version) && String.CompareOrdinal(all[i-1].date,all[i].date)>=0,"not newest first: "+all[i].version);
            foreach(string bad in new[]{ "text","# 1.3.1","# 1.3.1 | yesterday","# ../x | 2026-12-01","# 1.3.1 | 2026-12-01\nlead\nmore" }) { bool failed=false; try { News.Read(bad); } catch(FormatException) { failed=true; } Require(failed,"taken: "+bad); }
            string now=BuildIdentity.Version;
            // The calendar of the PC is not that of the notes: with some no date of 2026 can be read.
            var culture=System.Globalization.CultureInfo.CurrentCulture;
            try {
                foreach(string name in new[]{ "ar-SA","fa-IR","th-TH","tr-TR" }) { System.Globalization.CultureInfo.CurrentCulture=new System.Globalization.CultureInfo(name); Require(News.Read(System.Text.Encoding.UTF8.GetString(WebHost.Bytes("Liveleek.Versions"))).Count==all.Count,"not read under "+name); }
            } finally { System.Globalization.CultureInfo.CurrentCulture=culture; }
            Require(News.Due(null,now,false) && News.Due("",now,false) && News.Due("1.3.58.ribbit","1.3.59.ribbit",false),"not opened after an update");
            Require(!News.Due(null,now,true) && !News.Due(now,now,false) && !News.Due("9.9.9.z",now,false) && !News.Due("1.0.0.a","8.8.8.none",false),"opened on a first start, twice, after going back, or without notes");
            var made=News.Of(Sample());
            Require(made.lead=="A made-up version with a link." && made.date=="2027-01-02" && made.points.Count==2 && made.points[0]=="First. With code <b>and</b> marks." && made.points[1].Length<=281 && made.points[1].EndsWith("…"),"notes from GitHub: "+made.lead+" / "+String.Join(" / ",made.points));
            var none=News.Of(new AutoUpdate.Release { Version="1.3.99.a", Notes=null, Date="soon" }); Require(none.lead==null && none.points.Count==0 && none.date=="","a version without notes");
            string page=WebHost.Markup();
            Require(!page.Contains("/*VERSIONS*/") && page.Contains("\"version\":\""+now+"\"") && !page.Substring(page.IndexOf("all:[",StringComparison.Ordinal),4000).Contains("</script"),"the page does not hold the versions");
            Require(News.Text(all).Contains(now) && News.Text(all).Contains("installed"),"the classic window's text");
        }
        /// Check, find, install and open a version's page, with GitHub made up. Called with pre-releases off.
        internal static void Page(Launcher host,PreReleaseTests.World world,Profile profile,Install install) {
            Func<object,JsonElement> ask=o=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(o)));
            Func<string,JsonElement> news=action=>ask(new { kind="news", action }).GetProperty("news");
            // The build that runs in these tests is 1.3.58.
            AutoUpdate.Forget(); world.Clear(); world.Reply=_=>PreReleaseTests.Answer(PreReleaseTests.Made("1.3.58.ribbit"));
            Require(!ask(new { kind="poll" }).GetProperty("news").GetProperty("looked").GetBoolean(),"looked before it was asked to");
            var said=news("check"); Require(said.GetProperty("looked").GetBoolean() && said.GetProperty("newest").ValueKind==JsonValueKind.Null && world.Boxes.Count==0 && world.Asked.Count==1,"up to date");
            var none=ask(new { kind="news", action="install" }); Require(none.GetProperty("failed").GetBoolean() && !host.WebCloseRequested,"installed what is not there");
            world.Clear(); world.Reply=_=>PreReleaseTests.Answer(PreReleaseTests.Made("1.3.98.z"));
            said=news("check"); Require(said.GetProperty("newest").GetProperty("version").GetString()=="1.3.98.z" && said.GetProperty("newest").GetProperty("size").GetInt64()==90 && world.Boxes.Count==0 && world.Offers.Count==0,"a newer version");
            // No answer: said, and what was known before stays.
            world.Clear(); world.Reply=_=>throw new HttpRequestException("no network");
            var failed=ask(new { kind="news", action="check" }); Require(failed.GetProperty("failed").GetBoolean() && failed.GetProperty("message").GetString().Contains("GitHub") && failed.GetProperty("news").GetProperty("newest").GetProperty("version").GetString()=="1.3.98.z","no network");
            AutoUpdate.Playing=()=>true; Require(ask(new { kind="news", action="install" }).GetProperty("failed").GetBoolean() && !host.WebCloseRequested,"installed beside the game"); AutoUpdate.Playing=()=>false;
            // The button asks GitHub again: what changed since is said and not installed.
            Func<string,string> press=reply=>{ world.Clear(); world.Reply=_=>PreReleaseTests.Answer(reply); var r=ask(new { kind="news", action="install" }); Require(!host.WebCloseRequested && world.Offers.Count==0,"installed what had changed"); return r.GetProperty("message").GetString(); };
            Action<string> found=reply=>{ world.Clear(); world.Reply=_=>PreReleaseTests.Answer(reply); Require(news("check").GetProperty("newest").ValueKind==JsonValueKind.Object,"not found"); };
            string one98=PreReleaseTests.Made("1.3.98.z");
            found(one98); Require(press(PreReleaseTests.Made("1.3.99.y")).Contains("1.3.99") && AutoUpdate.Found.Version=="1.3.99.y","a newer one since");
            found(one98); Require(press(one98.Replace(new string('a',64),new string('b',64))).Contains("changed"),"another package under one name");
            found(one98); Require(press(PreReleaseTests.Made("1.3.58.ribbit")).Contains("no longer") && AutoUpdate.Found==null,"withdrawn");
            // Listed without its package; and a pre-release, which still asks.
            profile.PreReleases=true; install.Save(profile);
            world.Clear(); world.Reply=_=>PreReleaseTests.Answer(PreReleaseTests.All(PreReleaseTests.Made("1.3.97.q",false,"no sha")));
            said=news("check"); Require(said.GetProperty("unready").GetString()=="1.3.97.q" && said.GetProperty("newest").ValueKind==JsonValueKind.Null,"called up to date without a package");
            string early=PreReleaseTests.All(PreReleaseTests.Made("1.3.97.q",true)); found(early); Require(!AutoUpdate.Looked || AutoUpdate.Unready==null,"still called unready");
            world.Clear(); ask(new { kind="news", action="install" }); Require(world.Offers.Count==1 && !host.WebCloseRequested,"a pre-release does not ask");
            // Another window switches pre-releases off: no longer offered, at once.
            found(early); var second=new Install(install.Root); var theirs=second.Read(); theirs.PreReleases=false; second.Save(theirs); world.Clear();
            ask(new { kind="news", action="install" }); Require(AutoUpdate.Found==null && !profile.PreReleases && world.Offers.Count==0,"a pre-release after it was switched off");
            found(one98);
            // A page: of a version in the list or the one that was found, and of no other.
            string opened=null; var open=Launcher.CrashOpen; Launcher.CrashOpen=target=>opened=target;
            try {
                foreach(var one in new[]{ ("1.3.98.z","1.3.98.z"),("1.3.54.bunny","1.3.54.bunny"),("1.2.85.koala","release") }) { ask(new { kind="news", action="page", version=one.Item1 }); Require(opened=="https://github.com/"+AutoUpdate.Repository+"/releases/tag/"+one.Item2,"the page of "+one.Item1+": "+opened); }
                foreach(string odd in new[]{ "../../x","","9.9.9.z" }) { opened=null; bool refused=false; try { ask(new { kind="news", action="page", version=odd }); } catch(ArgumentException) { refused=true; } Require(refused && opened==null,"opened "+odd); }
            } finally { Launcher.CrashOpen=open; }
            Require(news("seen").GetProperty("seen").GetString()==BuildIdentity.Version && !news("seen").GetProperty("due").GetBoolean() && UiState.Load(install).NewsSeen==BuildIdentity.Version,"seen is not remembered");
            AutoUpdate.Forget(); world.Clear();
        }
    }
}
