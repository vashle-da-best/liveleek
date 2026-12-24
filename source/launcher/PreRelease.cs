using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Windows.Forms;

namespace Liveleek {
    /// "Get pre-release versions" (Updates). Off, AutoUpdate asks GitHub for the latest release, which
    /// is never a pre-release. On, it asks for the list instead and takes the newest by number of the
    /// full and the pre-releases that pass the same checks. Download, checksums, helper and rollback
    /// are AutoUpdate's own either way.
    ///
    /// The rule this rests on, for whoever publishes: every published build has a number of its own,
    /// higher than every one before it, pre-releases included, and the number is digits and dots
    /// first ("1.3.59.ribbit"). Versions are compared by those digits only, so a second build under a
    /// used number is offered to nobody who has the first, and a tag of another form, such as
    /// "1.5.0-rc1", is offered to nobody. The ZIP is named after the tag, "Liveleek-Windows-x64-<tag>-
    /// UPDATE.zip" with its .sha256 beside it, and holds that very version. A
    /// pre-release that proved good is marked as a full release as it is, same tag and files; one
    /// that needs a change is published under the next number.
    internal static partial class AutoUpdate {
        internal const string ListApi="https://api.github.com/repos/"+Repository+"/releases?per_page=100";
        internal const int MostPages=3, MostBytes=16*1024*1024;
        internal const string PreMark=" (pre-release)";

        /// Why there is no answer, in words for the player.
        internal sealed class NoAnswer : InvalidOperationException {
            public NoAnswer(string message,Exception inner=null) : base(message,inner) { }
        }
        internal sealed class Listed {
            /// Those that can be installed, and the newest of the others that is newer than this one.
            public readonly List<Release> Good=new List<Release>();
            public string Unusable;
            /// GitHub lists this very build as a pre-release now. False when it does not say so.
            public bool HavePre;
        }

        /// Sends one request. A test answers in its place. `list`: the client for the list, which is
        /// read as it comes in, compressed.
        internal static Func<HttpRequestMessage,bool,CancellationToken,HttpResponseMessage> Send=SendReal;
        static readonly HttpClient ListHttp=MakeListClient();
        static HttpClient MakeListClient() {
            var client=new HttpClient(new HttpClientHandler { AutomaticDecompression=DecompressionMethods.GZip }) { Timeout=TimeSpan.FromMinutes(1) };
            client.DefaultRequestHeaders.UserAgent.ParseAdd("Liveleek-Launcher");
            return client;
        }
        static HttpResponseMessage SendReal(HttpRequestMessage request,bool list,CancellationToken cancel) {
            return list ? ListHttp.SendAsync(request,HttpCompletionOption.ResponseHeadersRead,cancel).GetAwaiter().GetResult()
                : Http.SendAsync(request,cancel).GetAwaiter().GetResult();
        }
        internal static Func<DateTimeOffset> Now=()=>DateTimeOffset.UtcNow;
        /// GitHub asked for no more requests before this time.
        internal static DateTimeOffset RestUntil;

        /// The releases, from as few requests as will do: one, unless there are more than a hundred
        /// and none of the first hundred can be installed over `current`.
        internal static Listed List(TimeSpan timeout,string current) {
            if(Now()<RestUntil) throw Resting();
            var found=new Listed();
            using(var cancel=new CancellationTokenSource(timeout))
                for(int page=1;page<=MostPages;page++) {
                    var request=new HttpRequestMessage(HttpMethod.Get,ListApi+(page==1 ? "" : "&page="+page));
                    request.Headers.Accept.ParseAdd("application/vnd.github+json");
                    using(var response=Send(request,true,cancel.Token)) {
                        if(!response.IsSuccessStatusCode) throw Refused(response);
                        try { ReadList(Text(response.Content,cancel.Token),current,found); }
                        catch(JsonException e) { throw new NoAnswer("GitHub's list of versions could not be read. Try again later.",e); }
                        // Only whether there is a next page is taken from the header, never its address.
                        bool more=response.Headers.TryGetValues("Link",out var links) && links.Any(l=>l.Contains("rel=\"next\"",StringComparison.OrdinalIgnoreCase));
                        if(!more || Pick(found.Good,current,null)!=null) break;
                    }
                }
            return found;
        }

        /// 60 requests an hour from one address without an account, says GitHub; past that 403 or 429,
        /// with the time to wait for in X-RateLimit-Reset (seconds since 1970) or Retry-After.
        static NoAnswer Refused(HttpResponseMessage response) {
            int code=(int)response.StatusCode;
            string left=Header(response,"X-RateLimit-Remaining");
            var after=response.Headers.RetryAfter;
            if(code==429 || code==403 && (left=="0" || after!=null)) {
                DateTimeOffset now=Now(), until=now.AddMinutes(1);
                if(after?.Delta!=null) until=now+after.Delta.Value;
                else if(after?.Date!=null) until=after.Date.Value;
                else if(left=="0" && Int64.TryParse(Header(response,"X-RateLimit-Reset"),out long reset) && reset>0 && reset<253402300799) until=DateTimeOffset.FromUnixTimeSeconds(reset);
                // With a clock that is wrong here the time can be past already, or days away.
                RestUntil=until<=now ? now.AddMinutes(1) : until>now.AddHours(1) ? now.AddHours(1) : until;
                return Resting();
            }
            return new NoAnswer("GitHub did not say which versions there are (answer "+code+"). Try again later.");
        }
        static NoAnswer Resting() {
            return new NoAnswer("GitHub takes only so many requests an hour from one address, and they are used up. Try again after "+RestUntil.ToLocalTime().AddMinutes(1).ToString("HH:mm")+".");
        }
        static string Header(HttpResponseMessage response,string name) {
            return response.Headers.TryGetValues(name,out var values) ? values.FirstOrDefault()?.Trim() : null;
        }
        static string Text(HttpContent content,CancellationToken cancel) {
            using(var input=content.ReadAsStreamAsync(cancel).GetAwaiter().GetResult())
            using(var all=new MemoryStream()) {
                var buffer=new byte[1<<16]; int n;
                while((n=input.ReadAsync(buffer,0,buffer.Length,cancel).GetAwaiter().GetResult())>0) {
                    if(all.Length+n>MostBytes) throw new NoAnswer("GitHub's list of versions is too long to read.");
                    all.Write(buffer,0,n);
                }
                return Encoding.UTF8.GetString(all.GetBuffer(),0,(int)all.Length);
            }
        }

        internal static void ReadList(string json,string current,Listed into) {
            using(var doc=JsonDocument.Parse(json)) {
                if(doc.RootElement.ValueKind!=JsonValueKind.Array) throw new JsonException("Not a list.");
                foreach(var item in doc.RootElement.EnumerateArray()) {
                    // One that is not as it should be is passed over; the search goes on.
                    Release release=null; string tag=null; bool draft=false, pre=false;
                    try {
                        tag=item.TryGetProperty("tag_name",out var t) ? t.GetString() : null;
                        draft=Yes(item,"draft"); pre=Yes(item,"prerelease");
                        release=Parse(item);
                    } catch(InvalidOperationException) { } catch(KeyNotFoundException) { } catch(FormatException) { }
                    if(draft || !Proper(tag)) continue;
                    if(pre && String.Equals(tag,current,StringComparison.OrdinalIgnoreCase)) into.HavePre=true;
                    if(release!=null) into.Good.Add(release);
                    else if(Newer(tag,current) && (into.Unusable==null || Newer(tag,into.Unusable))) into.Unusable=tag;
                }
            }
        }
        static bool Yes(JsonElement item,string name) { return item.TryGetProperty(name,out var v) && v.ValueKind==JsonValueKind.True; }

        /// The newest by number that is newer than `current` and was not skipped; of two with one
        /// number the full release. Null with none.
        internal static Release Pick(IEnumerable<Release> list,string current,string skipped,string skippedPre=null) {
            Release best=null;
            foreach(var one in list) {
                if(!Newer(one.Version,current) || Skipped(one,skipped,skippedPre)) continue;
                if(best==null || Newer(one.Version,best.Version) || best.Pre && !one.Pre && !Newer(best.Version,one.Version)) best=one;
            }
            return best;
        }

        /// A pre-release that was skipped takes the pre-releases up to its number with it, and no full
        /// release: made a full one under the same tag it is offered again. A full release that was
        /// skipped takes everything up to its number with it.
        static bool Skipped(Release release,string skipped,string skippedPre) {
            return UpTo(release.Version,skipped) || release.Pre && UpTo(release.Version,skippedPre);
        }
        static bool UpTo(string version,string skipped) {
            return !String.IsNullOrWhiteSpace(skipped) && (String.Equals(version,skipped,StringComparison.OrdinalIgnoreCase) || Numbers(skipped).Length>0 && !Newer(version,skipped));
        }

        static string Named(Release release) { return Short(release.Version)+(release.Pre ? PreMark : ""); }

        /// "Check for updates" with nothing to offer.
        internal static string NothingNewer(Listed list,string current) {
            var newest=Pick(list.Good,"0",null);
            return "Liveleek "+Short(current)+" is up to date."+(list.HavePre ? " It is a pre-release." : "")+
                (newest==null ? " No other version was found." : " The newest version on GitHub is "+Named(newest)+", with pre-releases counted.")+
                (list.Unusable==null ? "" : "\n\nVersion "+Short(list.Unusable)+" is listed too, but without a complete update package, so it is not offered.");
        }

        /// The notes of a release: its own page, or the list when that address is not of this project.
        internal static string NotesPage(Release release) {
            string all="https://github.com/"+Repository+"/releases";
            return Uri.TryCreate(release.Page,UriKind.Absolute,out var page) && page.AbsoluteUri.StartsWith(all+"/",StringComparison.OrdinalIgnoreCase) ? page.AbsoluteUri : all;
        }

        /// The question for a pre-release: Yes, No (skip) or Cancel (later), as in the message box
        /// for a full one, with a link to its notes. A test answers in its place.
        internal static Func<IWin32Window,Release,bool,DialogResult> AskPre=(owner,release,have)=> {
            using(var window=PreWindow(release,have,owner==null)) return window.ShowDialog(owner);
        };
        internal static Form PreWindow(Release release,bool have,bool alone) {
            var window=new Form { Text="Liveleek update", FormBorderStyle=FormBorderStyle.FixedDialog, MaximizeBox=false, MinimizeBox=false,
                StartPosition=alone ? FormStartPosition.CenterScreen : FormStartPosition.CenterParent, ShowInTaskbar=alone, AutoSize=true, AutoSizeMode=AutoSizeMode.GrowAndShrink,
                BackColor=Theme.Base, ForeColor=Theme.Text, Font=Theme.Font(10) };
            var rows=new TableLayoutPanel { AutoSize=true, AutoSizeMode=AutoSizeMode.GrowAndShrink, ColumnCount=1, Padding=new Padding(18,16,18,14), BackColor=Theme.Base };
            int width=TextRenderer.MeasureText(new string('n',62),window.Font).Width;
            Action<Control> add=c=>{ c.Margin=new Padding(0,0,0,12); rows.Controls.Add(c); };
            Func<string,Label> line=text=>new Label { Text=text, AutoSize=true, MaximumSize=new Size(width,0) };
            var title=line("Liveleek "+Short(release.Version)+" is available (pre-release, for testing)"); title.Font=Theme.Font(12,true); add(title);
            add(line("Liveleek "+Short(release.Version)+" is a test version: it may have faults. Please report what you find. You have "+Short(Have)+(have ? PreMark : "")+"."));
            var notes=new LinkLabel { Text="Read its notes on GitHub", AutoSize=true, LinkColor=Theme.Cyan, ActiveLinkColor=Theme.Text, VisitedLinkColor=Theme.Cyan, AccessibleName="Read its notes on GitHub" };
            notes.LinkClicked+=(s,e)=> {
                string page=NotesPage(release);
                try { Launcher.CrashOpen(page); } catch(System.ComponentModel.Win32Exception) { notes.Text=page; }
            };
            add(notes);
            add(line("Download and install it now? ("+Math.Max(1,release.Size>>20)+" MB)"));
            add(line("Liveleek closes, updates and opens again. Settings, saves, caches and your DLLs stay."));
            var buttons=new FlowLayoutPanel { AutoSize=true, AutoSizeMode=AutoSizeMode.GrowAndShrink, WrapContents=false, Anchor=AnchorStyles.Right, Margin=new Padding(0,4,0,0) };
            Func<string,DialogResult,Button> button=(text,answer)=> {
                var b=new Button { Text=text, DialogResult=answer, AutoSize=true, MinimumSize=new Size(0,36), Padding=new Padding(8,0,8,0), Margin=new Padding(8,0,0,0), FlatStyle=FlatStyle.Flat, BackColor=Theme.Input, ForeColor=Theme.Text };
                buttons.Controls.Add(b); return b;
            };
            button("Download and install",DialogResult.Yes); button("Skip this version",DialogResult.No);
            var later=button("Ask again later",DialogResult.Cancel);
            rows.Controls.Add(buttons); window.Controls.Add(rows);
            // Enter pressed without reading must not install a test version.
            window.CancelButton=later; window.ActiveControl=later;
            return window;
        }
        /// `--preview <picture> PreReleaseOffer`: the question about a made-up version, drawn off the screen.
        internal static void PreviewOffer(string path) {
            using(var window=PreWindow(new Release { Version="1.3.59.sample", Pre=true, Size=92L<<20 },false,true)) {
                window.StartPosition=FormStartPosition.Manual; window.ShowInTaskbar=false; window.Location=new Point(-20000,-20000);
                window.Show(); Application.DoEvents();
                using(var image=new Bitmap(window.Width,window.Height)) {
                    window.DrawToBitmap(image,new Rectangle(Point.Empty,window.Size));
                    image.Save(path,System.Drawing.Imaging.ImageFormat.Png);
                }
            }
        }
    }

    internal sealed partial class Launcher {
        internal const string PreName="Get pre-release versions",
            PreAbout="These are test versions. They may have faults: please report the ones you find.",
            PreOff="Pre-release versions are off. What you have now stays until a newer full release is out.";
        /// Settings on other pages that the searches of Game and Advanced point to. Group: the page.
        internal static readonly Field[] Elsewhere={ new Field { Group="Updates", Key="prerelease beta preview early test version updates", Label=PreName, Description=PreAbout } };

        /// Every word looked for begins a word of its name or key words, one of them with three letters or
        /// more. Any part of a word would do for the lists themselves, but "rt" is in "report".
        internal static bool FitsElsewhere(Field field,string find) {
            string text=" "+(field.Label+" "+field.Key).Replace('-',' ');
            var words=find.Split(new[]{' ','-','\t'},StringSplitOptions.RemoveEmptyEntries);
            return words.Any(w=>w.Length>2) && words.All(w=>text.Contains(" "+w,StringComparison.OrdinalIgnoreCase));
        }

        void PreReleaseRow(TableLayoutPanel rows) {
            var early=new DarkCheck { Text=profile.PreReleases?"Enabled":"Disabled", AccessibleName=PreName, Checked=profile.PreReleases, AutoSize=true, Font=Theme.Font(8.75f), SwitchStyle=true };
            early.CheckedChanged+=(s,e)=>Apply(()=>{
                early.Text=early.Checked?"Enabled":"Disabled";
                profile.PreReleases=early.Checked; profile.SkippedUpdate=""; profile.SkippedPre=""; AutoUpdate.Forget(); Save();
                string said=early.Checked ? "Pre-release versions are on."+(profile.CheckUpdates ? "" : " Check at start is off, so they are looked for only when you press Check for updates.") : PreOff;
                message.Text=said;
                if(Running || AutoUpdate.Playing()) { message.Text=said+" Close the game to look for updates."; return; }
                if(AutoUpdate.Box(DialogOwner,said+"\n\nLook for updates now?","Liveleek update",MessageBoxButtons.YesNo,MessageBoxIcon.Question)==DialogResult.Yes) LookForUpdates();
            });
            Row(rows,PreName,early,Action("Report a fault",()=>Apply(()=>CrashOpen(CrashLinks.Issue))));
            Hint(rows,PreAbout);
            // The classic window has no room for the sentence under a row's name.
            if(webBackend) return;
            var about=Label(PreAbout,10,false,Theme.Muted); about.AutoSize=true; about.MaximumSize=new Size(480,0);
            Row(rows,"",about);
        }
        void LookForUpdates() {
            if(Running) throw new InvalidOperationException("Close the game before updating Liveleek.");
            // Another window may have switched pre-releases off, or skipped a version.
            using(install.Alone(false)) install.Unchanged(profile);
            if(!AutoUpdate.CheckNow(DialogOwner,install,profile)) return;
            if(webBackend) webCloseRequested=true;
            else Close();
        }
    }
}
