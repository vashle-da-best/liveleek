using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Text.Json;
using System.Threading;
using System.Windows.Forms;

namespace Liveleek {
    /// 1.3.58: "Get pre-release versions". Every answer of GitHub's and of the player's is made up
    /// here: nothing is asked for, downloaded or started.
    internal static class PreReleaseTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Pre-release test: "+message+"."); }
        internal const string Said="PASS (1.3.58, pre-releases): off as before with the same request; on the newest by number of both kinds, drafts, foreign links, missing digest or checksum file, broken entries, one number twice, skipped ones (one of each kind too), made full, withdrawn, tags of another form, a ZIP of another version, a clock that is ahead, a refusal with the setting off, a profile from its backup, another window, paging, rate limit, broken, too long and late answers, old profiles.";
        const string Repo="https://github.com/"+AutoUpdate.Repository;
        const string Latest="https://api.github.com/repos/vashle-da-best/liveleek/releases/latest", Listing="https://api.github.com/repos/vashle-da-best/liveleek/releases?per_page=100";

        /// One release as GitHub writes it. `fault`: what is wrong with it.
        internal static string Made(string tag,bool pre=false,string fault=null) {
            string zip="Liveleek-Windows-x64-"+tag+"-UPDATE.zip", at=(fault=="foreign" ? "https://example.com" : Repo)+"/releases/download/"+(fault=="dots" ? "../../../../else/evil/releases/download/" : "")+tag+"/";
            if(fault=="other zip") zip="Liveleek-Windows-x64-1.2.85.koala-UPDATE.zip";
            var assets=new List<object>();
            if(fault!="no zip") assets.Add(new { name=zip, size=94371840, digest=fault=="no digest" ? null : "sha256:"+new string('a',64), browser_download_url=at+zip });
            if(fault!="no sha") assets.Add(new { name=zip+".sha256", size=100, digest=(string)null, browser_download_url=(fault=="foreign sha" ? "https://example.com" : Repo)+"/releases/download/"+tag+"/"+zip+".sha256" });
            return JsonSerializer.Serialize(new { tag_name=tag, draft=fault=="draft", prerelease=pre, html_url=Repo+"/releases/tag/"+tag, body="notes", assets });
        }
        internal static string All(params string[] releases) { return "["+String.Join(",",releases)+"]"; }
        internal static HttpResponseMessage Answer(string text,int code=200,params (string,string)[] headers) {
            var answer=new HttpResponseMessage((HttpStatusCode)code) { Content=new StringContent(text) };
            foreach(var h in headers) answer.Headers.TryAddWithoutValidation(h.Item1,h.Item2);
            return answer;
        }

        /// GitHub, the message boxes and the clock as a test wants them.
        internal sealed class World : IDisposable {
            internal readonly List<string> Asked=new List<string>(), Boxes=new List<string>(), Offers=new List<string>();
            internal Func<string,HttpResponseMessage> Reply=_=>throw new HttpRequestException("no network");
            internal DialogResult Says=DialogResult.Cancel;
            internal DateTimeOffset Time=new DateTimeOffset(2026,12,23,12,0,0,TimeSpan.Zero);
            readonly string have=AutoUpdate.Have;
            readonly Func<HttpRequestMessage,bool,CancellationToken,HttpResponseMessage> send=AutoUpdate.Send;
            readonly Func<IWin32Window,string,string,MessageBoxButtons,MessageBoxIcon,DialogResult> box=AutoUpdate.Box;
            readonly Func<IWin32Window,AutoUpdate.Release,bool,DialogResult> ask=AutoUpdate.AskPre;
            readonly Func<bool> playing=AutoUpdate.Playing; readonly Func<DateTimeOffset> now=AutoUpdate.Now;
            internal World() {
                AutoUpdate.RestUntil=default; AutoUpdate.Forget(); AutoUpdate.Playing=()=>false; AutoUpdate.Now=()=>Time; AutoUpdate.Have=Runs;
                AutoUpdate.Send=(request,list,cancel)=> {
                    Require(request.Method==HttpMethod.Get && request.Headers.Accept.ToString()=="application/vnd.github+json" && list==!request.RequestUri.AbsoluteUri.EndsWith("/latest"),"the request itself");
                    Asked.Add(request.RequestUri.AbsoluteUri); return Reply(request.RequestUri.AbsoluteUri);
                };
                AutoUpdate.Box=(owner,text,title,buttons,icon)=>{ Boxes.Add(text); return buttons==MessageBoxButtons.OK ? DialogResult.OK : Says; };
                AutoUpdate.AskPre=(owner,release,have)=>{ Offers.Add(release.Version+(have ? " from a pre-release" : "")); return Says; };
            }
            internal void Clear() { Asked.Clear(); Boxes.Clear(); Offers.Clear(); AutoUpdate.RestUntil=default; }
            public void Dispose() { AutoUpdate.Send=send; AutoUpdate.Box=box; AutoUpdate.AskPre=ask; AutoUpdate.Playing=playing; AutoUpdate.Now=now; AutoUpdate.Have=have; AutoUpdate.RestUntil=default; AutoUpdate.Forget(); }
        }
        /// The version these tests are written for, whatever this build is.
        const string Runs="1.3.58.ribbit";

        static string Choice(string json,string current=Runs,string skipped=null,string skippedPre=null) {
            var into=new AutoUpdate.Listed(); AutoUpdate.ReadList(json,current,into);
            var r=AutoUpdate.Pick(into.Good,current,skipped,skippedPre); return r==null ? null : r.Version+(r.Pre ? AutoUpdate.PreMark : "");
        }
        static string Fails(Action action) { try { action(); return null; } catch(InvalidOperationException e) { return e.Message; } }

        internal static void Rules() {
            const string Pre=AutoUpdate.PreMark;
            // Order: by number, whatever the order of the list.
            Require(Choice(All(Made("1.3.59.a",true),Made("1.3.60.b"),Made("1.3.54.1.c")))=="1.3.60.b","a newer full release behind a pre-release");
            Require(Choice(All(Made("1.3.59.a"),Made("1.3.58.1.x",true),Made("1.3.61.b",true),Made("1.3.60.c",true)))=="1.3.61.b"+Pre,"the newest is not first in the list");
            Require(Choice(All(Made("1.3.9.a",true),Made("1.3.10.b",true)),"1.3.8")=="1.3.10.b"+Pre,"numbers compared as words");
            Require(Choice(All(Made("1.3.58.z",true),Made("1.3.57.z"),Made("release",true),Made("1.3.59-rc1",true),Made("1.5.0-rc1",true),Made("1.5.0-rc1"),Made("1.5.0.1rc"),Made("1.5.99999999999"),Made("1.5.0.a/../x")))==null,"an equal, older or unnumbered one is offered");
            // One number twice: the full one, either way round.
            Require(Choice(All(Made("1.3.59.a",true),Made("1.3.59.b")))=="1.3.59.b" && Choice(All(Made("1.3.59.b"),Made("1.3.59.a",true)))=="1.3.59.b","of one number the full release");
            Require(Choice(All(Made("1.3.59.a",true),Made("1.3.59.b",false,"no digest")))=="1.3.59.a"+Pre,"of one number the one that can be installed");
            Require(Choice(All(Made("v1.3.59")))=="v1.3.59" && Choice(All(Made("1.3.59")))=="1.3.59" && Choice(All(Made("1.3.59.a-2_b")))=="1.3.59.a-2_b","a tag without a name, or with a v");
            // Every present check, and the search goes on behind what fails.
            foreach(string fault in new[]{ "draft","foreign","foreign sha","other zip","dots","no digest","no zip","no sha" })
                Require(Choice(All(Made("1.3.60.bad",true,fault),Made("1.3.59.good",true)))=="1.3.59.good"+Pre && Choice(All(Made("1.3.60.bad",false,fault)))==null,"not passed over: "+fault);
            foreach(string broken in new[]{ "null","7","{}","{\"tag_name\":5}","{\"tag_name\":\"1.3.70\",\"assets\":7}","{\"tag_name\":\"1.3.70\",\"assets\":[{}]}","{\"tag_name\":\"1.3.70\",\"assets\":null}" })
                Require(Choice(All(broken,Made("1.3.59.good",true)))=="1.3.59.good"+Pre,"stopped by "+broken);
            // Skipped: a pre-release takes no later one with it and no full one; made full it is offered.
            const string skip="1.3.60.a";
            Require(Choice(All(Made("1.3.60.a",true)),skippedPre:skip)==null && Choice(All(Made("1.3.61.a",true),Made("1.3.60.a",true)),skippedPre:skip)=="1.3.61.a"+Pre,"a skipped pre-release");
            Require(Choice(All(Made("1.3.60.a")),skippedPre:skip)=="1.3.60.a" && Choice(All(Made("1.3.60.a",true),Made("1.3.60.b")),skippedPre:skip)=="1.3.60.b","the full release of a skipped number");
            Require(Choice(All(Made("1.3.60.a",true),Made("1.3.59.a",true)),skippedPre:skip)==null,"an older pre-release after a skipped one");
            Require(Choice(All(Made("1.3.60.a",true),Made("1.3.59.a")),skippedPre:skip)=="1.3.59.a","an older full release after a skipped pre-release");
            Require(Choice(All(Made("1.3.60.a",true),Made("1.3.59.a")),skipped:"1.3.59.a",skippedPre:skip)==null && Choice(All(Made("1.3.61.a",true),Made("1.3.60.a")),skipped:"1.3.59.a",skippedPre:skip)=="1.3.61.a"+Pre && Choice(All(Made("1.3.60.a")),skipped:"1.3.59.a",skippedPre:skip)=="1.3.60.a","one of each kind skipped");
            Require(Choice(All(Made("1.3.60.a"),Made("1.3.60.b",true),Made("1.3.59.a",true)),skipped:"1.3.60.a")==null && Choice(All(Made("1.3.61.b",true)),skipped:"1.3.60.a")=="1.3.61.b"+Pre,"a skipped full release");
            // The notes: only an address of this project is opened.
            Require(AutoUpdate.NotesPage(new AutoUpdate.Release { Page=Repo+"/releases/tag/1.3.59" })==Repo+"/releases/tag/1.3.59","the notes' page");
            foreach(string page in new[]{ null,"","file:///c:/x.exe","https://example.com/",Repo+"/releases/../../../else/x","https://github.com.example.com/"+AutoUpdate.Repository+"/releases/x" })
                Require(AutoUpdate.NotesPage(new AutoUpdate.Release { Page=page })==Repo+"/releases","a foreign page for the notes: "+page);
            Profiles();
            string root=Path.Combine(Path.GetTempPath(),"liveleek-pre-test-"+Guid.NewGuid().ToString("N")); Directory.CreateDirectory(root);
            try { using(var world=new World()) Asking(world,new Install(root)); } finally { Directory.Delete(root,true); }
            Archives();
            using(new World()) using(var window=AutoUpdate.PreWindow(new AutoUpdate.Release { Version="1.3.59.a", Pre=true, Size=90<<20 },true,true)) {
                var texts=new List<string>(); var pending=new Stack<Control>(); pending.Push(window);
                while(pending.Count>0) { var c=pending.Pop(); texts.Add(c.Text); foreach(Control x in c.Controls) pending.Push(x); }
                Require(texts.Contains("Liveleek 1.3.59 is available (pre-release, for testing)") && texts.Any(t=>t=="Liveleek 1.3.59 is a test version: it may have faults. Please report what you find. You have 1.3.58 (pre-release).") && texts.Any(t=>t.Contains("(90 MB)")) && texts.Contains("Read its notes on GitHub") &&
                    ((Button)window.CancelButton).DialogResult==DialogResult.Cancel && window.AcceptButton==null,"the question's words");
            }
        }

        /// The version is read from inside the ZIP: from either manifest, and null without one.
        static void Archives() {
            string file=Path.Combine(Path.GetTempPath(),"liveleek-pre-test-"+Guid.NewGuid().ToString("N")+".zip");
            try {
                foreach(var one in new[]{ (PackageUpdate.AnyVersionManifest,"1.3.59.a"),("update-manifest.json","1.2.85.koala"),("other.json",null) }) {
                    using(var zip=System.IO.Compression.ZipFile.Open(file,System.IO.Compression.ZipArchiveMode.Create))
                        using(var to=new StreamWriter(zip.CreateEntry(one.Item1).Open())) to.Write("{\"Format\":2,\"Product\":\"Liveleek\",\"TargetVersion\":\""+(one.Item2 ?? "x")+"\",\"BaseArchive\":\"b\",\"Files\":[]}");
                    Require(AutoUpdate.VersionIn(file)==one.Item2,"the version in "+one.Item1); File.Delete(file);
                }
            } finally { File.Delete(file); }
        }

        static void Profiles() {
            var codec=new JsonCodec();
            Require(!new Profile().PreReleases && !codec.Deserialize<Profile>("{\"Console\":\"series-s\",\"CheckUpdates\":true}").PreReleases,"on in a new or an old profile");
            var p=new Profile { PreReleases=true }; string text=codec.Serialize(p);
            // An older launcher knows no such property: it must be one it keeps and does not pass on.
            Require(text.Contains("\""+Profile.PreReleasesKey+"\":\"1\"") && !text.Contains("\"PreReleases\"") && codec.Deserialize<Profile>(text).PreReleases,"not kept where older launchers keep it");
            Require(!Profile.PreReleasesKey.StartsWith("LARP_"),"passed on to the game");
            p.PreReleases=false; Require(!codec.Serialize(p).Contains(Profile.PreReleasesKey),"off leaves something behind");
            p.SkippedPre="1.3.59.a"; text=codec.Serialize(p); Require(p.SkippedUpdate=="" && !text.Contains("\"SkippedPre\"") && codec.Deserialize<Profile>(text).SkippedPre=="1.3.59.a" && !Profile.SkippedPreKey.StartsWith("LARP_"),"the skipped pre-release is not kept");
            p.SkippedPre=""; Require(p.SkippedPre=="" && !codec.Serialize(p).Contains(Profile.SkippedPreKey),"nothing skipped leaves something behind");
            foreach(string odd in new[]{ "0","true","","yes",null }) { p.Advanced[Profile.PreReleasesKey]=odd; Require(!p.PreReleases,"on by "+odd); }
        }

        static void Asking(World world,Install install) {
            const string have=Runs;
            var p=new Profile();
            // Off: the one request of before, a pre-release is never seen.
            world.Reply=_=>Answer(Made("1.3.59.a"));
            Require(!AutoUpdate.AtStart(install,p) && world.Asked.Single()==Latest && world.Offers.Count==0 && world.Boxes.Single().StartsWith("Liveleek 1.3.59 is available. You have 1.3.58.\n\nDownload and install it now? (90 MB)"),"off, at start");
            world.Clear(); world.Says=DialogResult.No; AutoUpdate.AtStart(install,p); Require(p.SkippedUpdate=="1.3.59.a" && install.Read().SkippedUpdate=="1.3.59.a","off, skipped");
            world.Clear(); AutoUpdate.AtStart(install,p); Require(world.Boxes.Count==0 && world.Asked.Count==1,"off, a skipped one is asked about again");
            // Switched off after a pre-release was skipped: its full release is offered.
            p.SkippedUpdate=""; p.SkippedPre="1.3.59.a"; world.Says=DialogResult.Cancel; AutoUpdate.AtStart(install,p); Require(world.Boxes.Count==1,"off, made full after it was skipped");
            world.Clear(); world.Reply=_=>Answer(Made("1.3.54.1.bunny")); p.SkippedPre=""; AutoUpdate.CheckNow(null,install,p);
            Require(world.Boxes.Single()=="Liveleek 1.3.58 is up to date. The latest release is 1.3.54.1.","off, an older full release: "+world.Boxes.Single());
            // An answer marked as a pre-release is not taken, and a refusal is not "up to date".
            world.Clear(); world.Reply=_=>Answer(Made("1.3.60.a",true)); Require(!AutoUpdate.AtStart(install,p) && !AutoUpdate.CheckNow(null,install,p) && world.Offers.Count==0 && world.Boxes.Single()=="Liveleek 1.3.58 is up to date.","off, a pre-release is offered");
            world.Clear(); world.Reply=_=>Answer("",404); AutoUpdate.CheckNow(null,install,p); Require(world.Boxes.Single()=="Liveleek 1.3.58 is up to date.","off, no release at all");
            world.Clear(); world.Reply=_=>Answer("",500); Require(!AutoUpdate.AtStart(install,p) && (Fails(()=>AutoUpdate.CheckNow(null,install,p)) ?? "").Contains("(answer 500)") && world.Boxes.Count==0,"off, a server fault");
            world.Clear(); world.Reply=_=>Answer("{}",403,("X-RateLimit-Remaining","0")); Require(!AutoUpdate.AtStart(install,p) && (Fails(()=>AutoUpdate.CheckNow(null,install,p)) ?? "").Contains("Try again after ") && world.Boxes.Count==0 && world.Asked.Count==1,"off, the rate limit");
            p.CheckUpdates=false; world.Clear(); AutoUpdate.AtStart(install,p); p.PreReleases=true; AutoUpdate.AtStart(install,p); Require(world.Asked.Count==0,"asked at start with Check at start off");
            p.CheckUpdates=true;

            // On: one request, the pre-release's own question.
            world.Reply=_=>Answer(All(Made("1.3.59.a",true),Made("1.3.54.bunny")));
            world.Clear(); Require(!AutoUpdate.AtStart(install,p) && world.Asked.Single()==Listing && world.Offers.Single()=="1.3.59.a" && world.Boxes.Count==0,"on, at start");
            world.Clear(); world.Says=DialogResult.No; AutoUpdate.CheckNow(null,install,p); Require(world.Offers.Count==1 && install.Read().SkippedPre=="1.3.59.a" && install.Read().SkippedUpdate=="" && install.Read().PreReleases,"on, skipped");
            world.Clear(); AutoUpdate.AtStart(install,p); Require(world.Offers.Count==0,"on, a skipped one is asked about again");
            world.Says=DialogResult.Cancel; AutoUpdate.CheckNow(null,install,p); Require(world.Offers.Count==1,"on, a skipped one is hidden from the button");
            world.Clear(); world.Reply=_=>Answer(All(Made("1.3.59.a"))); AutoUpdate.AtStart(install,p); Require(world.Offers.Count==0 && world.Boxes.Single().StartsWith("Liveleek 1.3.59 is available. You"),"on, made full after it was skipped");
            // A full release and a newer pre-release are out together, both are skipped: one question each.
            p.SkippedUpdate=p.SkippedPre=""; world.Clear(); world.Says=DialogResult.No; world.Reply=_=>Answer(All(Made("1.3.60.a",true),Made("1.3.59.a")));
            for(int start=0;start<6;start++) AutoUpdate.AtStart(install,p);
            Require(world.Offers.Count==1 && world.Boxes.Count==1 && install.Read().SkippedPre=="1.3.60.a" && install.Read().SkippedUpdate=="1.3.59.a","skipping both does not end: "+world.Offers.Count+", "+world.Boxes.Count);
            world.Says=DialogResult.Cancel; p.SkippedUpdate=p.SkippedPre="";
            // Switched off, and the file is damaged before anything else is saved: the backup still says "on".
            string safe=File.ReadAllText(install.Saved); p.PreReleases=true; p.CheckUpdates=false; install.Save(p); p.CheckUpdates=true; install.Save(p); p.PreReleases=false; install.Save(p); File.WriteAllText(install.Saved,"{ damaged");
            var again=new Install(install.Root); var old=again.Load(out _); old.CheckUpdates=true; world.Clear(); world.Reply=_=>Answer(Made("1.3.54.bunny"));
            Require(old.PreReleases && again.FromBackup && !install.FromBackup && !AutoUpdate.AtStart(again,old) && world.Asked.Single()==Latest,"a profile from its backup asks for pre-releases");
            install.PutBack(safe); p.PreReleases=true;
            // This build is a pre-release only if GitHub says so; made full, or withdrawn, nothing is said or offered.
            world.Clear(); world.Reply=_=>Answer(All(Made(have,true),Made("1.3.60.a",true))); AutoUpdate.CheckNow(null,install,p); Require(world.Offers.Single()=="1.3.60.a from a pre-release","from a pre-release");
            world.Clear(); world.Reply=_=>Answer(All(Made(have,true),Made("1.3.54.bunny"))); AutoUpdate.CheckNow(null,install,p);
            Require(world.Offers.Count==0 && world.Boxes.Single()=="Liveleek 1.3.58 is up to date. It is a pre-release. The newest version on GitHub is 1.3.58 (pre-release), with pre-releases counted.","up to date on a pre-release: "+world.Boxes.Single());
            foreach(string list in new[]{ All(Made(have),Made("1.3.54.bunny")),All(Made("1.3.54.bunny")),All() }) {
                world.Clear(); world.Reply=_=>Answer(list); AutoUpdate.CheckNow(null,install,p); Require(world.Boxes.Single().StartsWith("Liveleek 1.3.58 is up to date. ") && !world.Boxes.Single().Contains("It is a pre-release"),"made full or withdrawn: "+world.Boxes.Single());
            }
            world.Clear(); world.Reply=_=>Answer(All(Made("1.3.60.a",true,"no zip"))); AutoUpdate.CheckNow(null,install,p); Require(world.Boxes.Single().Contains("Version 1.3.60 is listed too, but without a complete update package"),"one that is not complete is not named");

            // Paging: only while nothing can be installed, never past the third, never to the header's address.
            var next=("Link","<https://example.com/?page=2>; rel=\"next\", <https://example.com/?page=9>; rel=\"last\"");
            world.Clear(); world.Reply=url=>Answer(All(url==Listing ? Made("1.3.59.a",true) : Made("1.3.90.b")),200,next); AutoUpdate.CheckNow(null,install,p); Require(world.Asked.Count==1 && world.Offers.Single()=="1.3.59.a","a second page without need");
            world.Clear(); world.Reply=url=>url==Listing ? Answer(All(Made("1.3.60.a",true,"no zip")),200,next) : Answer(All(Made("1.3.59.b",true))); AutoUpdate.CheckNow(null,install,p);
            Require(world.Asked.SequenceEqual(new[]{ Listing,Listing+"&page=2" }) && world.Offers.Single()=="1.3.59.b","the second page");
            world.Clear(); world.Reply=url=>Answer(All(Made("1.3.1.a")),200,next); AutoUpdate.CheckNow(null,install,p); Require(world.Asked.Count==3,"pages without end");

            // The rate limit: said with the time, and kept to without asking again.
            string reset=world.Time.AddMinutes(20).ToUnixTimeSeconds().ToString(), at=world.Time.AddMinutes(21).ToLocalTime().ToString("HH:mm");
            world.Clear(); world.Reply=_=>Answer("{}",403,("X-RateLimit-Remaining","0"),("X-RateLimit-Reset",reset));
            string why=Fails(()=>AutoUpdate.CheckNow(null,install,p)); Require(why!=null && why.Contains("Try again after "+at+".") && world.Boxes.Count==0,"the rate limit: "+why);
            Require(Fails(()=>AutoUpdate.CheckNow(null,install,p))==why && !AutoUpdate.AtStart(install,p) && world.Asked.Count==1,"asked again before the time");
            p.PreReleases=false; Require(Fails(()=>AutoUpdate.CheckNow(null,install,p))==why && world.Asked.Count==1 && world.Boxes.Count==0,"up to date, says the button after the switch went off"); p.PreReleases=true;
            world.Time=world.Time.AddMinutes(21); world.Reply=_=>Answer(All(Made("1.3.59.a",true))); AutoUpdate.CheckNow(null,install,p); Require(world.Offers.Count==1,"not asked again after the time");
            world.Clear(); world.Reply=_=>Answer("",429,("Retry-After","90")); Fails(()=>AutoUpdate.CheckNow(null,install,p)); Require(AutoUpdate.RestUntil==world.Time.AddSeconds(90),"Retry-After");
            world.Clear(); world.Reply=_=>Answer("",429); Fails(()=>AutoUpdate.CheckNow(null,install,p)); Require(AutoUpdate.RestUntil==world.Time.AddMinutes(1),"a limit without a time");
            world.Clear(); world.Reply=_=>Answer("",403,("X-RateLimit-Remaining","0"),("X-RateLimit-Reset",world.Time.AddHours(-2).ToUnixTimeSeconds().ToString())); why=Fails(()=>AutoUpdate.CheckNow(null,install,p)); Require(AutoUpdate.RestUntil==world.Time.AddMinutes(1) && why.Contains("after "+world.Time.AddMinutes(2).ToLocalTime().ToString("HH:mm")),"a time that is past");
            world.Clear(); world.Reply=_=>Answer("",403,("X-RateLimit-Remaining","0"),("X-RateLimit-Reset","99999999999")); Fails(()=>AutoUpdate.CheckNow(null,install,p)); Require(AutoUpdate.RestUntil==world.Time.AddHours(1),"a time far away");

            // Broken, foreign, too long, failed and late: said by the button, silent at start.
            foreach(var bad in new (Func<HttpResponseMessage> Reply,string Said)[]{
                (()=>Answer("<html>"),"could not be read"),(()=>Answer("{\"message\":\"x\"}"),"could not be read"),(()=>Answer("[{\"tag_name\":"),"could not be read"),
                (()=>Answer("",500),"(answer 500)"),(()=>Answer("",403),"(answer 403)"),(()=>Answer("",404),"(answer 404)"),
                (()=>Answer(new string(' ',AutoUpdate.MostBytes+1)),"too long"),
                (()=>throw new OperationCanceledException("late"),"Could not reach GitHub"),(()=>throw new HttpRequestException("no network"),"no network") }) {
                world.Clear(); world.Reply=_=>bad.Reply(); why=Fails(()=>AutoUpdate.CheckNow(null,install,p)); Require(why!=null && why.Contains(bad.Said),"what the button says of "+bad.Said+": "+why);
                AutoUpdate.RestUntil=default; Require(!AutoUpdate.AtStart(install,p) && world.Boxes.Count==0 && world.Offers.Count==0,"not silent at start: "+bad.Said);
            }
            AutoUpdate.Playing=()=>true; world.Clear(); Require(!AutoUpdate.AtStart(install,p) && Fails(()=>AutoUpdate.CheckNow(null,install,p))!=null && world.Asked.Count==0,"asked while the game runs"); AutoUpdate.Playing=()=>false;
        }

        static IEnumerable<Control> Under(Control root) { foreach(Control c in root.Controls) { yield return c; foreach(var x in Under(c)) yield return x; } }

        /// The switch and the searches in the web window's host and in the classic window.
        internal static void Windows(string parent) {
            foreach(string find in new[]{ "pre-release","prerelease","pre release","Get pre-release versions","update","updates","beta","early test","PREVIEW","versions" }) Require(Launcher.FitsElsewhere(Launcher.Elsewhere[0],find),"not found by "+find);
            foreach(string find in new[]{ "","rt","re","v","ea","may","port","fault","find","one","view","lease","sion","ray","hdr","vram","pre rt","- -" }) Require(!Launcher.FitsElsewhere(Launcher.Elsewhere[0],find),"found by "+find);
            string opened=null; var open=Launcher.CrashOpen; Launcher.CrashOpen=target=>opened=target;
            try {
                foreach(bool web in new[]{ true,false }) using(var world=new World()) {
                    string kind=web ? "web: " : "classic: ";
                    var install=new Install(Path.Combine(parent,"pre-"+(web ? "web" : "classic"))); Directory.CreateDirectory(install.Root);
                    var profile=new Profile { DefaultsAdded=Profile.CleanedSet, SkippedUpdate="1.3.59.a", SkippedPre="1.3.59.a" };
                    using(var host=new Launcher(install,profile,"Test",web)) {
                        if(web) host.StartWeb(UiState.Load(install),false,_=>{ });
                        Action<string> show=page=>host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="navigate", page }));
                        show("Updates");
                        var box=Under(host).OfType<DarkCheck>().Single(c=>c.AccessibleName==Launcher.PreName);
                        Require(!box.Checked && box.Enabled,kind+"on before it was asked for");
                        Require(Under(host).OfType<Label>().Any(l=>web ? l.Text==Launcher.PreName && l.AccessibleDescription==Launcher.PreAbout : l.Text==Launcher.PreAbout),kind+"the line under it");
                        world.Reply=_=>Answer(All(Made("1.3.59.a",true)));
                        // "No" to the question: saved, and nothing is asked of GitHub.
                        world.Says=DialogResult.No; box.Checked=true;
                        Require(install.Read().PreReleases && install.Read().SkippedUpdate=="" && install.Read().SkippedPre=="" && world.Asked.Count==0 && world.Boxes.Single().EndsWith("Look for updates now?"),kind+"switched on");
                        box.Checked=false; Require(!install.Read().PreReleases && world.Boxes.Last().StartsWith(Launcher.PreOff) && world.Asked.Count==0,kind+"switched off");
                        world.Clear(); world.Says=DialogResult.Yes; AutoUpdate.AskPre=(owner,release,have)=>{ world.Offers.Add(release.Version); return DialogResult.Cancel; };
                        box.Checked=true; Require(world.Asked.Single()==Listing && world.Offers.Single()=="1.3.59.a",kind+"looked at once");
                        AutoUpdate.Playing=()=>true; world.Clear(); box.Checked=false; Require(world.Boxes.Count==0 && !install.Read().PreReleases,kind+"with the game running"); AutoUpdate.Playing=()=>false;
                        Under(host).OfType<PillButton>().Single(b=>b.Text=="Report a fault").WebClick(); Require(opened==CrashLinks.Issue,kind+"the report form"); opened=null;
                        // With Check at start off nothing would ever be offered by itself: it says so.
                        profile.CheckUpdates=false; world.Clear(); world.Says=DialogResult.No; box.Checked=true; Require(world.Boxes.Single().Contains("Check at start is off"),kind+"Check at start is off"); profile.CheckUpdates=true;
                        // Another window switched it off: this one takes that in and does not ask for pre-releases.
                        var other=new Install(install.Root); var theirs=other.Read(); theirs.PreReleases=false; other.Save(theirs); world.Clear();
                        if(web) host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="news", action="check" })); else Under(host).OfType<PillButton>().Single(b=>b.Text=="Check for updates").WebClick();
                        Require(world.Asked.Count==0 && world.Boxes.Count==0 && !profile.PreReleases,kind+"another window's change is not seen");
                        // The searches.
                        if(web) {
                            NewsTests.Page(host,world,profile,install);
                            foreach(string mode in new[]{ "advanced","game" }) {
                                var row=JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="catalog", mode }))).GetProperty("elsewhere")[0];
                                Require(row.GetProperty("label").GetString()==Launcher.PreName && row.GetProperty("page").GetString()=="Updates",kind+"not in the search of "+mode);
                            }
                            // Reset all is about the game's variables.
                            profile.PreReleases=true; profile.SkippedPre="1.3.59.a"; host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="catalog-reset" })); Require(install.Read().PreReleases && install.Read().SkippedPre=="1.3.59.a","Reset all switches it off");
                        } else foreach(string tab in new[]{ "Advanced","Game" }) {
                            show("Settings"); Under(host).OfType<PillButton>().First(b=>b.Text==tab).WebClick();
                            var list=Under(host).OfType<ListBox>().Single(); var search=Under(list.Parent).OfType<TextBox>().First();
                            Require(!list.Items.Contains(Launcher.PreName+"  ·  Updates"),kind+"listed without a search");
                            search.Text="pre-release"; Require((string)list.Items[0]==Launcher.PreName+"  ·  Updates" && list.SelectedIndex==0,kind+"not found by the search of "+tab);
                            search.Text="rt"; Require(!list.Items.Contains(Launcher.PreName+"  ·  Updates") && (list.Items.Count==0 || list.SelectedIndex==0),kind+"found by \"rt\"");
                            search.Text="pre-release";
                            Under(list.Parent).OfType<PillButton>().Single(b=>b.Text=="Open Updates").WebClick();
                            Require(Under(host).OfType<DarkCheck>().Any(c=>c.AccessibleName==Launcher.PreName),kind+"the search does not lead to it");
                        }
                    }
                }
            } finally { Launcher.CrashOpen=open; }
        }
    }
}
