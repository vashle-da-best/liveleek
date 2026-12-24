using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace Liveleek {
    /// Checks the public releases for a newer Liveleek and installs its UPDATE ZIP through the
    /// same helper as Updates → Apply update (PackageUpdate, any-version manifest). The ZIP's
    /// SHA-256 must match both the digest GitHub reports for the asset and the release's own
    /// .sha256 file before the helper is started; the helper checks it again before it replaces
    /// a file. Nothing is downloaded until the player says yes.
    internal static partial class AutoUpdate {
        internal const string Repository="vashle-da-best/liveleek";
        const string Api="https://api.github.com/repos/"+Repository+"/releases/latest";
        static readonly HttpClient Http=MakeClient();

        static HttpClient MakeClient() {
            var client=new HttpClient { Timeout=TimeSpan.FromMinutes(10) };
            // A generic client name only: nothing about the player or the PC.
            client.DefaultRequestHeaders.UserAgent.ParseAdd("Liveleek-Launcher");
            return client;
        }

        internal sealed class Release {
            public string Version, Notes, Page, ZipUrl, ZipName, ShaUrl, Digest, Date;
            public long Size;
            /// Marked as a pre-release on GitHub (PreRelease.cs).
            public bool Pre;
        }

        /// The numbered part of a version ("1.3.14.kangaroo" → 1, 3, 14).
        internal static int[] Numbers(string version) {
            var numbers=new System.Collections.Generic.List<int>();
            foreach(string part in (version??"").Trim().TrimStart('v','V').Split('.')) {
                int n;
                if(!Int32.TryParse(part,out n) || n<0) break;
                numbers.Add(n);
            }
            return numbers.ToArray();
        }

        /// Whether `candidate` is a later release than `current`, by their numbers.
        internal static bool Newer(string candidate,string current) {
            int[] a=Numbers(candidate), b=Numbers(current);
            if(a.Length==0 || b.Length==0) return false;
            for(int i=0;i<Math.Max(a.Length,b.Length);i++) {
                int x=i<a.Length?a[i]:0, y=i<b.Length?b[i]:0;
                if(x!=y) return x>y;
            }
            return false;
        }

        /// What a tag must look like: digits and dots, then a dot and a name. "1.5.0-rc1" would count as
        /// 1.5, and whoever took it would never be offered 1.5.0.
        static readonly Regex Tag=new Regex(@"\A[vV]?[0-9]{1,9}(\.[0-9]{1,9})*(\.[A-Za-z][A-Za-z0-9._-]*)?\z",RegexOptions.CultureInvariant);
        internal static bool Proper(string tag) { return tag!=null && Tag.IsMatch(tag); }

        /// The latest public release, or null with no UPDATE ZIP and digest on it. The ZIP and its
        /// checksum file count only under the names and addresses that belong to the tag.
        internal static Release Parse(string json) {
            using(var doc=JsonDocument.Parse(json)) return Parse(doc.RootElement);
        }
        static Release Parse(JsonElement root) {
            if(root.TryGetProperty("draft",out var draft) && draft.ValueKind==JsonValueKind.True) return null;
            string tag=root.TryGetProperty("tag_name",out var t) ? t.GetString() : null;
            if(!Proper(tag) || !root.TryGetProperty("assets",out var assets)) return null;
            var release=new Release {
                Version=tag,
                Notes=root.TryGetProperty("body",out var body) ? body.GetString() : "",
                Page=root.TryGetProperty("html_url",out var page) ? page.GetString() : "",
                Date=root.TryGetProperty("published_at",out var at) && at.ValueKind==JsonValueKind.String ? at.GetString() : null,
                Pre=Yes(root,"prerelease")
            };
            string wanted="Liveleek-Windows-x64-"+tag+"-UPDATE.zip";
            foreach(var asset in assets.EnumerateArray()) {
                string name=asset.GetProperty("name").GetString()??"";
                string url=asset.GetProperty("browser_download_url").GetString()??"";
                if(String.Equals(name,wanted,StringComparison.OrdinalIgnoreCase)) {
                    release.ZipName=name; release.ZipUrl=url;
                    release.Size=asset.TryGetProperty("size",out var size) ? size.GetInt64() : 0;
                    string digest=asset.TryGetProperty("digest",out var d) && d.ValueKind==JsonValueKind.String ? d.GetString() : "";
                    if(digest.StartsWith("sha256:",StringComparison.OrdinalIgnoreCase)) release.Digest=digest.Substring(7).ToLowerInvariant();
                } else if(String.Equals(name,wanted+".sha256",StringComparison.OrdinalIgnoreCase)) release.ShaUrl=url;
            }
            if(!IsGitHub(release.ZipUrl,tag,wanted) || !IsGitHub(release.ShaUrl,tag,wanted+".sha256") || !PackageUpdate.ValidChecksum(release.Digest)) return null;
            return release;
        }

        /// The whole address, so that none can lead out of the repository by "..".
        static bool IsGitHub(string url,string tag,string name) {
            return String.Equals(url,"https://github.com/"+Repository+"/releases/download/"+tag+"/"+name,StringComparison.OrdinalIgnoreCase);
        }

        /// Null: there is no full release that can be installed (404: none at all).
        internal static Release Latest(TimeSpan timeout) {
            if(Now()<RestUntil) throw Resting();
            using(var cancel=new CancellationTokenSource(timeout)) {
                var request=new HttpRequestMessage(HttpMethod.Get,Api);
                request.Headers.Accept.ParseAdd("application/vnd.github+json");
                using(var response=Send(request,false,cancel.Token)) {
                    if(response.StatusCode==System.Net.HttpStatusCode.NotFound) return null;
                    if(!response.IsSuccessStatusCode) throw Refused(response);
                    var release=Parse(response.Content.ReadAsStringAsync(cancel.Token).GetAwaiter().GetResult());
                    // GitHub never answers this with a pre-release. If it did, nobody here asked for one.
                    return release!=null && release.Pre ? null : release;
                }
            }
        }

        /// The first 64-hex word of a .sha256 file ("<hash>  <name>").
        internal static string ShaFile(string text) {
            foreach(string word in (text??"").Split(new[]{' ','\t','\r','\n','*'},StringSplitOptions.RemoveEmptyEntries))
                if(PackageUpdate.ValidChecksum(word)) return word.ToLowerInvariant();
            return null;
        }

        static string Short(string version) { return Numbers(version).Length==0 ? version : String.Join(".",Numbers(version)); }

        static bool GameRunning() {
            foreach(string name in Install.RuntimeProcesses)
                foreach(var p in Process.GetProcessesByName(name)) using(p) if(!p.HasExited) return true;
            return false;
        }

        /// The version the manifest in an update ZIP names; null without one.
        internal static string VersionIn(string zip) {
            using(var archive=System.IO.Compression.ZipFile.OpenRead(zip)) {
                var entry=archive.GetEntry(PackageUpdate.AnyVersionManifest) ?? archive.GetEntry("update-manifest.json");
                if(entry==null) return null;
                using(var reader=new StreamReader(entry.Open())) return new JsonCodec().Deserialize<PackageUpdate.FullManifest>(reader.ReadToEnd())?.TargetVersion;
            }
        }

        /// The version that runs. A test puts its own in its place.
        internal static string Have=BuildIdentity.Version;
        /// What a test puts its own answers in place of: is the game running, and the message box.
        internal static Func<bool> Playing=GameRunning;
        internal static Func<IWin32Window,string,string,MessageBoxButtons,MessageBoxIcon,DialogResult> Box=(owner,text,title,buttons,icon)=>MessageBox.Show(owner,text,title,buttons,icon);

        /// At start: a quick look (a few seconds at most, silent on any failure); a newer release
        /// is offered. True when the helper was started and this launcher should exit.
        internal static bool AtStart(Install install,Profile profile) {
            if(!profile.CheckUpdates || Playing()) return false;
            Release latest;
            // A profile taken from its backup is one change old: it may say "on" after it was switched off.
            if(profile.PreReleases && !install.FromBackup) {
                Listed list;
                try { list=List(TimeSpan.FromSeconds(4),Have); } catch(Exception) { return false; }
                Look(Pick(list.Good,Have,null));
                latest=Pick(list.Good,Have,profile.SkippedUpdate,profile.SkippedPre);
                return latest!=null && Offer(null,install,profile,latest,list.HavePre);
            }
            try { latest=Latest(TimeSpan.FromSeconds(4)); } catch(Exception) { return false; }
            Look(latest);
            if(latest==null || !Newer(latest.Version,Have)) return false;
            if(String.Equals(profile.SkippedUpdate,latest.Version,StringComparison.OrdinalIgnoreCase)) return false;
            return Offer(null,install,profile,latest);
        }

        /// From Updates → Check for updates: says what it found either way.
        internal static bool CheckNow(IWin32Window owner,Install install,Profile profile) {
            if(Playing()) throw new InvalidOperationException("Close the game before updating Liveleek.");
            Release latest;
            if(profile.PreReleases) {
                Listed list;
                try { list=List(TimeSpan.FromSeconds(15),Have); }
                catch(NoAnswer) { throw; }
                catch(Exception e) { throw new InvalidOperationException("Could not reach GitHub to check for updates. "+e.GetBaseException().Message); }
                latest=Pick(list.Good,Have,null); Look(latest);
                if(latest!=null) return Offer(owner,install,profile,latest,list.HavePre);
                Box(owner,NothingNewer(list,Have),"Liveleek update",MessageBoxButtons.OK,MessageBoxIcon.Information);
                return false;
            }
            try { latest=Latest(TimeSpan.FromSeconds(15)); }
            catch(NoAnswer) { throw; }
            catch(Exception e) { throw new InvalidOperationException("Could not reach GitHub to check for updates. "+e.GetBaseException().Message); }
            Look(latest);
            if(latest==null || !Newer(latest.Version,Have)) {
                Box(owner,"Liveleek "+Short(Have)+" is up to date."+
                    (latest==null ? "" : " The latest release is "+Short(latest.Version)+"."),"Liveleek update",MessageBoxButtons.OK,MessageBoxIcon.Information);
                return false;
            }
            return Offer(owner,install,profile,latest);
        }

        /// What the last check of this session said, for the Updates page: the newest version that can be
        /// installed (skipped or not), or null with `Looked` when this one is up to date.
        internal static Release Found; internal static bool Looked;
        /// A newer version that is listed without a complete update package, when nothing else is newer.
        internal static string Unready;
        static void Look(Release newest) { Found=newest!=null && Newer(newest.Version,Have) ? newest : null; Looked=true; Unready=null; }
        internal static void Forget() { Found=null; Looked=false; Unready=null; }
        /// A check that only fills the page: no question and no message box.
        internal static void CheckQuiet(Profile profile) {
            if(Playing()) throw new InvalidOperationException("Close the game before updating Liveleek.");
            try {
                if(!profile.PreReleases) { Look(Latest(TimeSpan.FromSeconds(15))); return; }
                var list=List(TimeSpan.FromSeconds(15),Have);
                Look(Pick(list.Good,Have,null)); if(Found==null) Unready=list.Unusable;
            }
            catch(NoAnswer) { throw; }
            catch(Exception e) { throw new InvalidOperationException("Could not reach GitHub to check for updates. "+e.GetBaseException().Message); }
        }
        /// The button beside the version that was found. It is the answer already: only a pre-release still
        /// says what it is. True when this launcher should close.
        internal static bool Take(IWin32Window owner,Install install,Profile profile) {
            if(Playing()) throw new InvalidOperationException("Close the game before updating Liveleek.");
            if(Found==null) throw new InvalidOperationException("Check for updates first.");
            // The launcher may have been open for hours: what was withdrawn, replaced or made a pre-release
            // since is not installed, nor a pre-release that another window switched off.
            var shown=Found; CheckQuiet(profile);
            if(Found==null) throw new InvalidOperationException("Liveleek "+shown.Version+" is no longer offered.");
            if(Found.Version!=shown.Version || Found.Digest!=shown.Digest || Found.Pre!=shown.Pre) throw new InvalidOperationException("GitHub's offer has changed: it is now Liveleek "+Named(Found)+". Press the button again to install it.");
            return Offer(owner,install,profile,Found,false,true);
        }
        static bool Offer(IWin32Window owner,Install install,Profile profile,Release latest,bool havePre=false,bool wanted=false) {
            string ask="Liveleek "+Short(latest.Version)+" is available. You have "+Short(Have)+".\n\n"+
                "Download and install it now? ("+Math.Max(1,latest.Size>>20)+" MB)\n\n"+
                "Liveleek closes, updates and opens again. Settings, saves, caches and your DLLs stay.\n\n"+
                "Yes: update now.   No: skip this version.   Cancel: ask again next time.";
            var answer=latest.Pre ? AskPre(owner,latest,havePre) : wanted ? DialogResult.Yes : Box(owner,ask,"Liveleek update",MessageBoxButtons.YesNoCancel,MessageBoxIcon.Information);
            if(answer==DialogResult.No) {
                // Each kind in its own place: in one place two versions that are out together push each
                // other out, and the question comes at every start.
                if(latest.Pre) profile.SkippedPre=latest.Version; else profile.SkippedUpdate=latest.Version;
                try { install.Save(profile); } catch(Exception) { }
                return false;
            }
            if(answer!=DialogResult.Yes) return false;
            string zip=Download(owner,install,profile,latest);
            if(zip==null) return false;
            if(GameRunning()) {
                MessageBox.Show(owner,"Close the game before updating Liveleek.","Liveleek update",MessageBoxButtons.OK,MessageBoxIcon.Warning);
                CleanDownload(zip);
                return false;
            }
            return StartHelper(install,zip,latest.Digest);
        }

        /// Downloads the UPDATE ZIP into the install's temp folder with a progress window and checks
        /// it; null (said to the player) when it fails or is cancelled.
        static string Download(IWin32Window owner,Install install,Profile profile,Release latest) {
            string folder=Path.Combine(install.Temp(profile),"liveleek-download-"+Guid.NewGuid().ToString("N"));
            string zip=Path.Combine(folder,Path.GetFileName(latest.ZipName));
            string error=null;
            bool finished=false;
            using(var cancel=new CancellationTokenSource())
            using(var window=new Form { Text="Liveleek update", ClientSize=new Size(520,150),
                StartPosition=FormStartPosition.CenterScreen, FormBorderStyle=FormBorderStyle.FixedDialog,
                MaximizeBox=false, MinimizeBox=false, ShowInTaskbar=owner==null, BackColor=Theme.Base, ForeColor=Theme.Text, Font=Theme.Font(10) }) {
                var status=new Label { Text="Downloading Liveleek "+Named(latest)+"…", Dock=DockStyle.Fill, Padding=new Padding(18,16,18,0) };
                var bar=new ProgressBar { Dock=DockStyle.Bottom, Height=9, Maximum=1000 };
                var stop=new Button { Text="Cancel", Dock=DockStyle.Bottom, Height=38, FlatStyle=FlatStyle.Flat, BackColor=Theme.Input, ForeColor=Theme.Text };
                stop.Click+=(s,e)=>cancel.Cancel();
                window.FormClosing+=(s,e)=>{
                    if(finished) return;
                    e.Cancel=true;
                    cancel.Cancel();
                };
                window.Controls.Add(status); window.Controls.Add(stop); window.Controls.Add(bar);
                Theme.Fit(window);
                window.Shown+=async (s,e)=>{
                    try {
                        Directory.CreateDirectory(folder);
                        File.WriteAllText(Path.Combine(folder,".liveleek-download"),latest.Digest);
                        string published;
                        using(var sha=await Http.GetAsync(latest.ShaUrl,cancel.Token)) {
                            sha.EnsureSuccessStatusCode();
                            published=ShaFile(await sha.Content.ReadAsStringAsync(cancel.Token));
                        }
                        if(!String.Equals(published,latest.Digest,StringComparison.OrdinalIgnoreCase))
                            throw new InvalidDataException("The release's checksum file does not match GitHub's digest for the ZIP. Nothing was installed.");
                        using(var response=await Http.GetAsync(latest.ZipUrl,HttpCompletionOption.ResponseHeadersRead,cancel.Token)) {
                            response.EnsureSuccessStatusCode();
                            long total=response.Content.Headers.ContentLength??latest.Size;
                            using(var input=await response.Content.ReadAsStreamAsync(cancel.Token))
                            using(var output=new FileStream(zip,FileMode.CreateNew,FileAccess.Write,FileShare.None,1<<16,true)) {
                                var buffer=new byte[1<<16]; long done=0; int n;
                                while((n=await input.ReadAsync(buffer,0,buffer.Length,cancel.Token))>0) {
                                    await output.WriteAsync(buffer,0,n,cancel.Token);
                                    done+=n;
                                    if(total>0) bar.Value=(int)Math.Min(1000,done*1000/total);
                                    status.Text="Downloading Liveleek "+Named(latest)+"… "+(done>>20)+" of "+Math.Max(1,total>>20)+" MB";
                                }
                            }
                        }
                        status.Text="Checking the download…";
                        string actual=await Task.Run(()=>{ using(var input=File.OpenRead(zip)) return PackageUpdate.Hash(input); });
                        if(!String.Equals(actual,latest.Digest,StringComparison.OrdinalIgnoreCase))
                            throw new InvalidDataException("The downloaded ZIP does not match its published SHA-256. Nothing was installed.");
                        // The helper installs whatever version is in it.
                        string inside=await Task.Run(()=>VersionIn(zip));
                        if(!String.Equals(inside,latest.Version,StringComparison.OrdinalIgnoreCase))
                            throw new InvalidDataException("The ZIP published as Liveleek "+latest.Version+" holds "+(inside==null ? "no Liveleek update" : "version "+inside)+". Nothing was installed.");
                    } catch(OperationCanceledException) {
                        error="";
                    } catch(Exception x) {
                        error=x.GetBaseException().Message;
                    }
                    finished=true;
                    window.Close();
                };
                window.ShowDialog(owner);
            }
            if(error==null) return zip;
            CleanDownload(zip);
            if(error.Length>0) MessageBox.Show(owner,"The update was not installed.\n\n"+error,"Liveleek update",MessageBoxButtons.OK,MessageBoxIcon.Warning);
            return null;
        }

        internal static void CleanDownload(string zip) {
            try {
                string folder=Path.GetDirectoryName(Path.GetFullPath(zip));
                string name=Path.GetFileName(folder);
                const string prefix="liveleek-download-";
                if(!name.StartsWith(prefix,StringComparison.Ordinal) ||
                    !Guid.TryParseExact(name.Substring(prefix.Length),"N",out _) ||
                    !File.Exists(Path.Combine(folder,".liveleek-download"))) return;
                File.Delete(zip);
                File.Delete(Path.Combine(folder,".liveleek-download"));
                Directory.Delete(folder);
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }

        /// The helper (a copy of this launcher) waits for this one to exit, applies the ZIP and
        /// opens Liveleek again.
        internal static bool StartHelper(Install install,string zip,string hash) {
            string helperDir=Path.Combine(install.Root,"temp","liveleek-update-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(helperDir);
            string helper=Path.Combine(helperDir,"Liveleek.Update.exe");
            File.Copy(Application.ExecutablePath,helper);
            var start=new ProcessStartInfo(helper) {
                UseShellExecute=false,
                Arguments=String.Join(" ",new[]{"--apply-liveleek-update",Install.Quote(install.Root),
                    Install.Quote(zip),hash,Process.GetCurrentProcess().Id.ToString(),"--reopen"})
            };
            using(var process=Process.Start(start)) {
                if(process==null) throw new InvalidOperationException("Could not start the Liveleek update.");
            }
            return true;
        }
    }
}
