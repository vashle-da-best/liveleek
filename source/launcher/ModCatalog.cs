using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Security.Cryptography;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;

namespace Liveleek {
    /// One mod of the catalog.
    internal sealed class CatalogMod {
        internal string Id="", Name="", Repo="", Forge="", Category="", Description="", Lead="", Image="", Avatar="", Licence="", Homepage="", Latest="", LatestAt="", Page="", Listed="", Body="", Icon="";
        internal List<string> Also=new List<string>(), Topics=new List<string>(), Shots=new List<string>();
        /// The developer proved on PortWatch that the repository is theirs. It says nothing about the files.
        internal bool OwnerVerified;
        /// (build name, says it works, reports)
        internal List<(string Build,string Name,int Yes,int Reports)> Works=new List<(string,string,int,int)>();
        internal int Likes, Stars;
        internal double Trending;
        internal bool Archived;
        /// The branch whose newest commit is the version, for one without releases; null otherwise.
        internal string Branch => Forge.StartsWith("branch:",StringComparison.Ordinal) ? Forge.Substring(7) : null;
        internal bool WorksOn(string build) { return Works.Any(x=>x.Build==build && x.Yes*2>=Math.Max(1,x.Reports) && x.Yes>0); }
    }
    public sealed class ModAsset {
        public string Name { get; set; }
        public string Url { get; set; }
        public string Sha256 { get; set; }
        public long Size { get; set; }
        /// Its SHA-256 was compared with one its host published. Null: there was none, or an older launcher took it.
        public bool? Compared { get; set; }
    }
    /// The very version that was asked for is not to be had any more.
    internal sealed class ModGone : IOException { internal ModGone(string message) : base(message) { } }
    internal sealed class ModRelease { public string Tag, Notes, At; public bool Pre; public List<ModAsset> Assets=new List<ModAsset>(); }

    /// The mods PortWatch lists, their releases on the code hosts, and downloads. Everything
    /// fetched is data: names and text are shown, never run, and a file is used only after its
    /// SHA-256 matched the one asked for.
    internal sealed class ModCatalog {
        /// The list with its descriptions, icons and screenshots, then the plain one for when that
        /// does not answer. Both hold the same mods. Not const: ModTests names its own.
        internal static string[] Feeds={ "https://portwatch-vi.xyz/api/mods", "https://portwatch-vi.xyz/data/mods.json" };
        /// PortWatch cuts a description at 8,000 characters; one this long may go on in the README.
        const int CutBody=7900;
        internal const int MostShots=6;
        /// What Make cannot decode: drawings, and the videos some list among their pictures.
        static readonly Regex Unreadable=new Regex(@"\.(svg|avif|mp4|webm)([?#]|\z)",RegexOptions.IgnoreCase|RegexOptions.CultureInvariant);
        /// The list as people read it, named on the Mods page.
        internal const string Page="https://portwatch-vi.xyz/mods/";
        const string RecipesUrl="https://raw.githubusercontent.com/"+AutoUpdate.Repository+"/main/mod-recipes.json";
        internal const long LargestDownload=4L<<30;
        const int LargestFeed=64<<20;
        /// Kinds of entry that are not mods for this launcher: other launchers.
        static readonly HashSet<string> NotListed=new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "launchers" };
        readonly string folder;
        readonly object gate=new object();
        List<CatalogMod> mods=new List<CatalogMod>();
        Dictionary<string,CatalogMod> byId=new Dictionary<string,CatalogMod>(StringComparer.Ordinal);
        ModRecipes recipes;
        internal DateTime Read { get; private set; }

        static readonly HttpClient Http=MakeClient();
        static HttpClient MakeClient() {
            var client=new HttpClient(new SocketsHttpHandler { AutomaticDecompression=DecompressionMethods.All, PooledConnectionLifetime=TimeSpan.FromMinutes(5) }) { Timeout=Timeout.InfiniteTimeSpan };
            // A generic client name only: nothing about the player or the PC.
            client.DefaultRequestHeaders.UserAgent.ParseAdd("Liveleek-Launcher");
            return client;
        }

        internal ModCatalog(string cacheFolder) {
            folder=cacheFolder;
            recipes=ModRecipes.Parse(Install.Resource("Liveleek.ModRecipes"));
            try {
                var newer=ModRecipes.Parse(File.ReadAllText(Path.Combine(folder,"mod-recipes.json")));
                if(newer.Revision>recipes.Revision) recipes=newer;
            } catch(Exception e) when(Ordinary(e)) { }
            try { Take(File.ReadAllText(FeedFile)); Read=File.GetLastWriteTimeUtc(FeedFile); } catch(Exception e) when(Ordinary(e)) { }
        }
        string FeedFile => Path.Combine(folder,"mods.json");
        /// Failures of a disk, a server or a file that is not what it should be.
        internal static bool Ordinary(Exception e) {
            return e is IOException || e is UnauthorizedAccessException || e is HttpRequestException || e is JsonException || e is InvalidDataException ||
                e is InvalidOperationException || e is KeyNotFoundException || e is FormatException || e is ArgumentException || e is OperationCanceledException;
        }

        internal List<CatalogMod> All { get { lock(gate) return mods; } }
        internal CatalogMod Find(string id) { lock(gate) return id!=null && byId.TryGetValue(id,out var mod) ? mod : null; }
        // What the pages of this list say of other mods, each read when it is first asked for.
        ModNeeds.Index names; Dictionary<string,List<ModSaid>> saidOf=new Dictionary<string,List<ModSaid>>(StringComparer.Ordinal);
        /// Another number for every list or set of recipes read, for whoever keeps something worked out from it.
        internal int Stamp { get; private set; }
        internal List<ModSaid> Said(string id) {
            CatalogMod mod; List<CatalogMod> list; ModNeeds.Index index; Dictionary<string,List<ModSaid>> memo;
            lock(gate) { if(id==null || !byId.TryGetValue(id,out mod)) return new List<ModSaid>(); if(saidOf.TryGetValue(id,out var have)) return have; list=mods; index=names; memo=saidOf; }
            index??=new ModNeeds.Index(list); var said=ModNeeds.Read(mod,index);
            // A list that came in the meantime has a memo of its own.
            lock(gate) { if(memo==saidOf) names=index; return memo[id]=said; }
        }
        internal ModRecipe Recipe(string id) { lock(gate) return recipes.For(id); }

        internal static HttpResponseMessage Get(string url,TimeSpan timeout,string etag=null,string accept=null) {
            using(var cancel=new CancellationTokenSource(timeout)) {
                var request=new HttpRequestMessage(HttpMethod.Get,url);
                if(!String.IsNullOrEmpty(etag)) request.Headers.TryAddWithoutValidation("If-None-Match",etag);
                if(accept!=null) request.Headers.Accept.ParseAdd(accept);
                return Http.SendAsync(request,HttpCompletionOption.ResponseHeadersRead,cancel.Token).GetAwaiter().GetResult();
            }
        }
        static byte[] Body(HttpResponseMessage response,int most,TimeSpan timeout) {
            using(var cancel=new CancellationTokenSource(timeout))
            using(var input=response.Content.ReadAsStream(cancel.Token))
            using(var output=new MemoryStream()) {
                var buffer=new byte[1<<16]; int n;
                while((n=input.ReadAsync(buffer,0,buffer.Length,cancel.Token).GetAwaiter().GetResult())>0) {
                    if(output.Length+n>most) throw new InvalidDataException("The answer is larger than expected.");
                    output.Write(buffer,0,n);
                }
                return output.ToArray();
            }
        }

        /// Text at `url`, kept on disk with its ETag and asked for again only after `fresh`. With
        /// no connection, the kept copy whatever its age.
        string Cached(string url,string file,TimeSpan fresh,int most,string accept=null,bool force=false,Action<string> check=null) {
            string path=Path.Combine(folder,file), tagPath=path+".etag";
            bool have=File.Exists(path);
            if(have && !force && DateTime.UtcNow-File.GetLastWriteTimeUtc(path)<fresh) return File.ReadAllText(path);
            try {
                using(var response=Get(url,TimeSpan.FromSeconds(20),have && File.Exists(tagPath) ? File.ReadAllText(tagPath) : null,accept)) {
                    if(have && response.StatusCode==HttpStatusCode.NotModified) { File.SetLastWriteTimeUtc(path,DateTime.UtcNow); return File.ReadAllText(path); }
                    if(response.StatusCode==HttpStatusCode.NotFound) return null;
                    if(!response.IsSuccessStatusCode) throw new HttpRequestException(Said(response));
                    string text=Install.Utf8.GetString(Body(response,most,TimeSpan.FromSeconds(60)));
                    check?.Invoke(text); // before the kept copy is replaced
                    Install.Write(path,text);
                    string etag=response.Headers.ETag==null ? "" : response.Headers.ETag.ToString();
                    if(etag.Length>0) Install.Write(tagPath,etag); else if(File.Exists(tagPath)) File.Delete(tagPath);
                    return text;
                }
            } catch(Exception e) when(have && !force && Ordinary(e)) { return File.ReadAllText(path); }
        }
        static string Said(HttpResponseMessage response) {
            bool limit=response.StatusCode==HttpStatusCode.TooManyRequests || (response.StatusCode==HttpStatusCode.Forbidden && response.Headers.TryGetValues("X-RateLimit-Remaining",out var left) && left.FirstOrDefault()=="0");
            if(!limit) return "The server answered "+(int)response.StatusCode+".";
            string when="";
            if(response.Headers.TryGetValues("X-RateLimit-Reset",out var reset) && Int64.TryParse(reset.FirstOrDefault(),out long seconds))
                when=" Try again after "+DateTimeOffset.FromUnixTimeSeconds(seconds).ToLocalTime().ToString("HH:mm")+".";
            return "GitHub allows 60 lookups an hour, and they are used up."+when;
        }

        /// Reads the list again if it is older than ten minutes (or `force`), and the recipes once a day.
        internal void Refresh(bool force) {
            ReadList(force);
            Tidy();
            try {
                string json=Cached(RecipesUrl,"mod-recipes.json",TimeSpan.FromHours(force?1:24),4<<20);
                if(json!=null) { var newer=ModRecipes.Parse(json); lock(gate) if(newer.Revision>recipes.Revision) { recipes=newer; Stamp++; } }
            } catch(Exception e) when(Ordinary(e)) { }
        }
        internal void ReadList(bool force) { Take(ReadFeed(force)); Read=DateTime.UtcNow; }
        /// The kept list while it is fresh, else the first of Feeds that answers with one. Without
        /// any, the kept one whatever its age, unless the player asked for a new one.
        string ReadFeed(bool force) {
            bool have=File.Exists(FeedFile); string problem=null;
            if(have && !force && DateTime.UtcNow-File.GetLastWriteTimeUtc(FeedFile)<TimeSpan.FromMinutes(10)) return File.ReadAllText(FeedFile);
            foreach(string url in Feeds) {
                try {
                    string text=Cached(url,"mods.json",TimeSpan.Zero,LargestFeed,null,true,json=>{ if(!Parse(json).Any(x=>x.Listed.Length>0)) throw new InvalidDataException("PortWatch's mod list came back empty."); });
                    if(text!=null) return text;
                } catch(Exception e) when(Ordinary(e)) { problem??=e.Message; }
            }
            if(have && !force) return File.ReadAllText(FeedFile);
            throw new InvalidDataException(problem??"PortWatch has no mod list at its usual address.");
        }
        /// Pictures nobody has looked at for a month go; one in use is fetched again every two weeks.
        void Tidy() {
            try {
                foreach(var file in new DirectoryInfo(Path.Combine(folder,"pictures")).EnumerateFiles("*.jpg"))
                    if(DateTime.UtcNow-file.LastWriteTimeUtc>TimeSpan.FromDays(30)) TryDelete(file.FullName);
            } catch(Exception e) when(Ordinary(e)) { }
        }
        void Take(string json) {
            var read=Parse(json);
            lock(gate) {
                mods=read; byId=new Dictionary<string,CatalogMod>(StringComparer.Ordinal);
                foreach(var mod in read) byId[mod.Id]=mod;
                names=null; saidOf=new Dictionary<string,List<ModSaid>>(StringComparer.Ordinal); Stamp++;
            }
        }

        static string Text(JsonElement e,string key) { return e.ValueKind==JsonValueKind.Object && e.TryGetProperty(key,out var v) && v.ValueKind==JsonValueKind.String ? v.GetString() : ""; }
        static double Number(JsonElement e,string key) { return e.ValueKind==JsonValueKind.Object && e.TryGetProperty(key,out var v) && v.ValueKind==JsonValueKind.Number ? v.GetDouble() : 0; }
        static bool True(JsonElement e,string key) { return e.ValueKind==JsonValueKind.Object && e.TryGetProperty(key,out var v) && v.ValueKind==JsonValueKind.True; }
        static IEnumerable<JsonElement> List(JsonElement e,string key) { return e.ValueKind==JsonValueKind.Object && e.TryGetProperty(key,out var v) && v.ValueKind==JsonValueKind.Array ? v.EnumerateArray().ToArray() : new JsonElement[0]; }
        internal static bool SafeId(string id) { return id!=null && Regex.IsMatch(id,@"^[a-z0-9][a-z0-9._-]{0,99}\z") && !id.Contains("..") && ModPaths.Safe(id); }
        internal static bool SafeRepo(string repo) { return repo!=null && Regex.IsMatch(repo,@"^[A-Za-z0-9_.-]+(/[A-Za-z0-9_.-]+)+\z") && !repo.Split('/').Any(x=>x=="." || x==".."); }

        /// The list, one entry at a time: an entry this launcher cannot read is left out, and
        /// kinds and fields it does not know are carried or ignored, so a longer list still reads.
        internal static List<CatalogMod> Parse(string json) {
            var result=new List<CatalogMod>(); var seen=new HashSet<string>(StringComparer.Ordinal);
            using(var doc=JsonDocument.Parse(json)) {
                if(doc.RootElement.ValueKind!=JsonValueKind.Object || !doc.RootElement.TryGetProperty("mods",out var all) || all.ValueKind!=JsonValueKind.Array)
                    throw new InvalidDataException("PortWatch's mod list could not be read.");
                foreach(var x in all.EnumerateArray()) {
                    string id=Text(x,"id"), repo=Text(x,"repo"), category=Text(x,"category").ToLowerInvariant();
                    if(!SafeId(id) || !SafeRepo(repo) || NotListed.Contains(category) || True(x,"hidden") || !seen.Add(id)) continue;
                    x.TryGetProperty("gh",out var gh);
                    JsonElement release=default; if(gh.ValueKind==JsonValueKind.Object) gh.TryGetProperty("release",out release);
                    string forge=Text(x,"forge"); if(forge.Length==0) forge="github";
                    string page=Text(x,"repoUrl"); if(!page.StartsWith("https://",StringComparison.Ordinal)) page="https://github.com/"+repo;
                    string about=Text(x,"summary").Trim(); if(about.Length==0) about=Text(gh,"description"); if(about.Length>300) about=about.Substring(0,300)+"…";
                    string banner=Text(x,"bannerUrl"), licence=Text(gh,"licence");
                    result.Add(new CatalogMod {
                        Id=id, Repo=repo, Forge=forge, Category=category.Length==0?"other":category, Name=Text(x,"name").Length==0?id:Text(x,"name"),
                        Description=about, Lead=Text(gh,"lead"), Image=banner.Length>0?banner:Text(gh,"image"), Avatar=Text(gh,"avatar"), Licence=licence.Length>0?licence:Text(x,"licence"),
                        Body=Text(x,"body").Trim(), Icon=Text(x,"iconUrl"), OwnerVerified=True(x,"verified"),
                        Shots=List(x,"gallery").Select(v=>v.ValueKind==JsonValueKind.String ? v.GetString() : Text(v,"url")).Where(v=>v.StartsWith("https://",StringComparison.Ordinal) && !Unreadable.IsMatch(v)).Distinct().Take(MostShots).ToList(), Homepage=Text(gh,"homepage"),
                        Latest=Text(release,"tag"), LatestAt=Text(release,"at"), Page=page, Archived=True(gh,"archived"), Listed=Text(x,"listedAt"),
                        Likes=(int)Number(x,"likes"), Stars=(int)Number(gh,"stars"), Trending=Number(x,"trending"),
                        Also=List(x,"also").Where(v=>v.ValueKind==JsonValueKind.String).Select(v=>v.GetString()).ToList(),
                        Topics=List(gh,"topics").Where(v=>v.ValueKind==JsonValueKind.String).Select(v=>v.GetString()).ToList(),
                        Works=List(x,"works").Select(v=>(Text(v,"build"),Text(v,"name"),(int)Number(v,"yes"),(int)Number(v,"n"))).Where(v=>v.Item1.Length>0).ToList()
                    });
                }
            }
            if(!seen.Contains(ModLayout.Vise)) result.Add(new CatalogMod { Id=ModLayout.Vise, Name="VISE", Repo="letilav0/VISE", Forge="github", Category="hooks", Page="https://github.com/letilav0/VISE", Description="Runs Luau scripts and plugins. Many mods need it.", Licence="MIT" });
            result.Add(new CatalogMod { Id=ModLayout.ReShade, Name="ReShade", Repo="crosire/reshade", Forge="reshade", Category="graphics", Page="https://reshade.me", Homepage="https://reshade.me", Licence="BSD-3-Clause",
                Description="Post-processing effects and add-ons, drawn on the game's picture.", Lead="The build with add-on support, from reshade.me. Press Home in the game to open it. Add the standard effects to have something to turn on." });
            result.Add(new CatalogMod { Id="reshade-effects", Name="ReShade standard effects", Repo="crosire/reshade-shaders", Forge="branch:slim", Category="graphics", Page="https://github.com/crosire/reshade-shaders",
                Description="ReShade's own set of effects: sharpening, colour, deband and more.", Lead="Installs beside ReShade. Every effect starts off; turn them on in ReShade's menu (Home)." });
            return result;
        }

        // ---- Releases -------------------------------------------------------------------------

        static string CacheName(string text) { return Convert.ToHexString(SHA256.HashData(Install.Utf8.GetBytes(text))).Substring(0,24).ToLowerInvariant(); }

        readonly Dictionary<string,List<ModRelease>> releaseMemo=new Dictionary<string,List<ModRelease>>(StringComparer.Ordinal);
        /// Already-cached release metadata on disk (0 network calls), used to refine card badges.
        internal List<ModRelease> CachedReleases(CatalogMod mod) {
            if(mod==null || mod.Forge=="reshade" || mod.Branch!=null) return null;
            string key=mod.Forge+"|"+mod.Repo;
            lock(gate) if(releaseMemo.TryGetValue(key,out var got)) return got;
            string path=Path.Combine(folder,"releases",CacheName(key)+".json");
            if(!File.Exists(path)) return null;
            try {
                var parsed=ParseReleases(File.ReadAllText(path),mod.Forge=="gitlab");
                lock(gate) releaseMemo[key]=parsed;
                return parsed;
            } catch(Exception e) when(Ordinary(e)) { return null; }
        }
        /// The releases of `mod`, newest first.
        internal List<ModRelease> Releases(CatalogMod mod,bool force=false) {
            string key="releases\\"+CacheName(mod.Forge+"|"+mod.Repo)+".json";
            if(mod.Forge=="reshade") {
                string tags=Cached("https://api.github.com/repos/crosire/reshade/tags?per_page=30",key,TimeSpan.FromHours(6),4<<20,"application/vnd.github+json",force);
                using(var doc=JsonDocument.Parse(tags??"[]")) return ReShadeReleases(doc.RootElement);
            }
            if(mod.Branch!=null) {
                string commits=Cached("https://api.github.com/repos/"+mod.Repo+"/commits?per_page=5&sha="+Uri.EscapeDataString(mod.Branch),key,TimeSpan.FromHours(6),4<<20,"application/vnd.github+json",force);
                using(var doc=JsonDocument.Parse(commits??"[]"))
                    return doc.RootElement.EnumerateArray().Select(c=>Text(c,"sha")).Where(x=>Regex.IsMatch(x,"^[0-9a-f]{40}$")).Select(sha=>BranchRelease(mod,sha)).ToList();
            }
            string url;
            switch(mod.Forge) {
                case "github": url="https://api.github.com/repos/"+mod.Repo+"/releases?per_page=30"; break;
                case "gitlab": url="https://gitlab.com/api/v4/projects/"+Uri.EscapeDataString(mod.Repo)+"/releases?per_page=30"; break;
                // Codeberg, Codefloe and others run Forgejo, with one API.
                default: url=Host(mod)+"/api/v1/repos/"+mod.Repo+"/releases?limit=30"; break;
            }
            string json=Cached(url,key,TimeSpan.FromMinutes(20),16<<20,mod.Forge=="github"?"application/vnd.github+json":"application/json",force);
            var list=json==null ? new List<ModRelease>() : ParseReleases(json,mod.Forge=="gitlab");
            lock(gate) releaseMemo[mod.Forge+"|"+mod.Repo]=list;
            return list;
        }
        static string Host(CatalogMod mod) { return new Uri(mod.Page).GetLeftPart(UriPartial.Authority); }
        internal static List<ModRelease> ParseReleases(string json,bool gitlab) {
            var result=new List<ModRelease>();
            using(var doc=JsonDocument.Parse(json)) {
                if(doc.RootElement.ValueKind!=JsonValueKind.Array) return result;
                foreach(var r in doc.RootElement.EnumerateArray()) {
                    if(True(r,"draft") || Text(r,"tag_name").Length==0) continue;
                    var release=new ModRelease { Tag=Text(r,"tag_name"), Notes=Text(r,gitlab?"description":"body"), At=Text(r,gitlab?"released_at":"published_at"), Pre=True(r,"prerelease") };
                    JsonElement holder=r; string list="assets", link="browser_download_url";
                    if(gitlab) { if(!r.TryGetProperty("assets",out holder)) continue; list="links"; link="direct_asset_url"; }
                    foreach(var a in List(holder,list)) {
                        string digest=Text(a,"digest"), url=Text(a,link);
                        if(!url.StartsWith("https://",StringComparison.Ordinal)) continue;
                        release.Assets.Add(new ModAsset { Name=Text(a,"name"), Url=url, Size=(long)Number(a,"size"), Sha256=digest.StartsWith("sha256:",StringComparison.Ordinal) && PackageUpdate.ValidChecksum(digest.Substring(7)) ? digest.Substring(7).ToLowerInvariant() : null });
                    }
                    result.Add(release);
                }
            }
            return result;
        }
        internal static List<ModRelease> ReShadeReleases(JsonElement tags) {
            return tags.EnumerateArray().Select(x=>Text(x,"name")).Where(x=>Regex.IsMatch(x,@"^v\d+\.\d+\.\d+$") && !AutoUpdate.Newer("6.8.0",x)).Select(ReShadeRelease).ToList();
        }
        static ModRelease ReShadeRelease(string tag) {
            string name="ReShade_Setup_"+tag.TrimStart('v')+"_Addon.exe";
            return new ModRelease { Tag=tag, Notes="", At="", Assets={ new ModAsset { Name=name, Url="https://reshade.me/downloads/"+name } } };
        }
        static ModRelease BranchRelease(CatalogMod mod,string sha) {
            return new ModRelease { Tag=sha.Substring(0,10), Notes="", At="", Assets={ new ModAsset { Name=mod.Repo.Split('/').Last()+"-"+sha+".zip", Url="https://codeload.github.com/"+mod.Repo+"/zip/"+sha } } };
        }

        /// The mod's own page text (its README), for the detail view; "" without one.
        internal string Readme(CatalogMod mod) {
            if(mod.Body.Length>0 && mod.Body.Length<CutBody) return mod.Body;
            if(mod.Forge!="github" && mod.Branch==null) return mod.Body;
            foreach(string name in new[]{"README.md","readme.md"}) {
                string text=Cached("https://raw.githubusercontent.com/"+mod.Repo+"/"+(mod.Branch??"HEAD")+"/"+name,"readme\\"+CacheName(mod.Repo+name)+".md",TimeSpan.FromHours(12),2<<20);
                if(!String.IsNullOrWhiteSpace(text)) return text.Length>40000 ? text.Substring(0,40000)+"\n\n…" : text;
            }
            return mod.Body;
        }

        /// The release a share code names. On GitHub its files have a fixed address, so no lookup
        /// is spent on it; elsewhere the release is looked up.
        internal ModRelease Exact(CatalogMod mod,string tag,List<ModAsset> pinned) {
            if(mod.Forge=="github" && pinned!=null && pinned.Count>0)
                return new ModRelease { Tag=tag, Notes="", At="", Assets=pinned.Select(x=>new ModAsset { Name=x.Name, Sha256=x.Sha256,
                    Url="https://github.com/"+mod.Repo+"/releases/download/"+Uri.EscapeDataString(tag)+"/"+Uri.EscapeDataString(x.Name) }).ToList() };
            if(mod.Forge=="reshade" && Regex.IsMatch(tag,@"^v\d+\.\d+\.\d+$")) return ReShadeRelease(tag);
            if(mod.Branch!=null && pinned!=null && pinned.Count==1) {
                var sha=Regex.Match(pinned[0].Name,"[0-9a-f]{40}"); if(sha.Success && sha.Value.StartsWith(tag,StringComparison.Ordinal)) return BranchRelease(mod,sha.Value);
            }
            var found=Releases(mod).FirstOrDefault(x=>x.Tag==tag) ?? Releases(mod,true).FirstOrDefault(x=>x.Tag==tag);
            if(found==null) throw new ModGone(mod.Name+" "+tag+" is no longer offered by its author.");
            return found;
        }

        // ---- Files ----------------------------------------------------------------------------

        /// Set only by ModTests: where a download goes in place of its address.
        internal static Func<string,Uri> Reroute;
        /// Downloads `asset` to `file` and returns its SHA-256; an expected one that differs, and
        /// the file is deleted and refused.
        internal static string Download(ModAsset asset,string file,Action<long,long> progress,CancellationToken cancel) {
            Directory.CreateDirectory(Path.GetDirectoryName(file));
            try {
                using(var hash=IncrementalHash.CreateHash(HashAlgorithmName.SHA256))
                using(var first=CancellationTokenSource.CreateLinkedTokenSource(cancel)) {
                    first.CancelAfter(TimeSpan.FromSeconds(60));
                    using(var response=Http.SendAsync(new HttpRequestMessage(HttpMethod.Get,Reroute==null ? new Uri(asset.Url) : Reroute(asset.Url)),HttpCompletionOption.ResponseHeadersRead,first.Token).GetAwaiter().GetResult()) {
                        if(response.StatusCode==HttpStatusCode.NotFound) throw new ModGone(asset.Name+" is no longer offered by its author.");
                        if(!response.IsSuccessStatusCode) throw new HttpRequestException(Said(response));
                        long total=response.Content.Headers.ContentLength??asset.Size, done=0;
                        if(total>LargestDownload) throw new InvalidDataException(asset.Name+" is larger than Liveleek downloads.");
                        using(var input=response.Content.ReadAsStream(cancel))
                        using(var output=new FileStream(file,FileMode.Create,FileAccess.Write,FileShare.None,1<<17)) {
                            var buffer=new byte[1<<17];
                            while(true) {
                                // A minute without a byte is a dead connection.
                                first.CancelAfter(TimeSpan.FromSeconds(60));
                                int n=input.ReadAsync(buffer,0,buffer.Length,first.Token).GetAwaiter().GetResult();
                                if(n==0) break;
                                done+=n; if(done>LargestDownload) throw new InvalidDataException(asset.Name+" is larger than Liveleek downloads.");
                                output.Write(buffer,0,n); hash.AppendData(buffer,0,n); progress(done,total);
                            }
                        }
                        if(total>0 && done!=total) throw new IOException("The download of "+asset.Name+" stopped early.");
                    }
                    string actual=Convert.ToHexString(hash.GetHashAndReset()).ToLowerInvariant();
                    if(!String.IsNullOrEmpty(asset.Sha256) && !actual.Equals(asset.Sha256,StringComparison.OrdinalIgnoreCase))
                        throw new InvalidDataException(asset.Name+" is not the file that was asked for: its SHA-256 differs. Nothing was installed.");
                    return actual;
                }
            } catch(OperationCanceledException) when(!cancel.IsCancellationRequested) { TryDelete(file); throw new IOException("The server stopped answering while "+asset.Name+" was downloading.");
            } catch { TryDelete(file); throw; }
        }
        internal static void TryDelete(string file) { try { File.Delete(file); } catch(IOException) { } catch(UnauthorizedAccessException) { } }

        internal static bool ArchiveExtension(string path) {
            if(String.IsNullOrEmpty(path)) return false;
            string p=path.ToLowerInvariant();
            return p.EndsWith(".zip",StringComparison.Ordinal) || p.EndsWith(".7z",StringComparison.Ordinal) || p.EndsWith(".rar",StringComparison.Ordinal) ||
                p.EndsWith(".tar.gz",StringComparison.Ordinal) || p.EndsWith(".tgz",StringComparison.Ordinal) || p.EndsWith(".tar.zst",StringComparison.Ordinal) ||
                p.EndsWith(".tar.xz",StringComparison.Ordinal) || p.EndsWith(".tar.bz2",StringComparison.Ordinal);
        }

        /// Unpacks a zip, 7z/rar/tar archive (via Windows built-in bsdtar), or a setup program with
        /// a zip at its end (ReShade's), into `into`. An entry that would leave the folder refuses the whole file.
        internal static List<string> Unpack(string archivePath,string into,CancellationToken cancel) {
            if(!ZipExtension(archivePath) && ArchiveExtension(archivePath)) return UnpackWithTar(archivePath,into,cancel);
            const int files=200000;
            var names=new List<string>(); long total=0;
            using(var file=new FileStream(archivePath,FileMode.Open,FileAccess.Read,FileShare.Read))
            using(var archive=new ZipArchive(file.Length>0 && ZipExtension(archivePath) ? file : After(file),ZipArchiveMode.Read)) {
                if(archive.Entries.Count>files) throw new InvalidDataException("This zip has too many files.");
                foreach(var entry in archive.Entries) {
                    cancel.ThrowIfCancellationRequested();
                    string name=entry.FullName.Replace('\\','/');
                    if(name.EndsWith("/",StringComparison.Ordinal) || name.Length==0) continue;
                    while(name.StartsWith("./",StringComparison.Ordinal)) name=name.Substring(2);
                    if(!ModPaths.Safe(name)) {
                        if(name.Split('/').Contains("..") || name.StartsWith("/",StringComparison.Ordinal) || name.Contains(":")) throw new InvalidDataException("This zip has a file that would leave its folder. Nothing was installed.");
                        continue; // a name Windows cannot hold
                    }
                    total+=entry.Length; if(total>MostUnpacked) throw new InvalidDataException(TooLarge);
                    string target=Path.Combine(into,name.Replace('/','\\'));
                    Directory.CreateDirectory(Path.GetDirectoryName(target));
                    using(var input=entry.Open()) using(var output=new FileStream(target,FileMode.Create,FileAccess.Write,FileShare.None,1<<16)) {
                        var buffer=new byte[1<<16]; long left=entry.Length; int n;
                        while((n=input.Read(buffer,0,buffer.Length))>0) { left-=n; if(left<0) throw new InvalidDataException("This zip is damaged."); output.Write(buffer,0,n); }
                    }
                    names.Add(name);
                }
            }
            return names;
        }
        const string HasLink="This archive contains a link to another folder or file. Nothing was installed.", TooLarge="This mod is larger than Liveleek installs.";
        /// The most one download may unpack to; only ModTests changes it.
        internal static long MostUnpacked=16L<<30;
        /// What unpacking leaves free on the drive, or half of what was free where that is less.
        const long KeepFree=512L<<20;
        /// The free space of a drive; only ModTests changes it.
        internal static Func<string,long> FreeOn=root=>new DriveInfo(root).AvailableFreeSpace;
        /// Windows tells nothing of a network path: then there is no limit but the drive's own.
        static long Free(string folder) {
            try { return FreeOn(Path.GetPathRoot(Path.GetFullPath(folder))); } catch(Exception e) when(e is ArgumentException || e is IOException || e is UnauthorizedAccessException) { return Int64.MaxValue; }
        }
        /// The files under `folder`. A link in it is refused, not followed: what is behind it is the player's.
        internal static IEnumerable<FileInfo> Walk(string folder) {
            foreach(var entry in new DirectoryInfo(folder).EnumerateFileSystemInfos()) {
                if((entry.Attributes & FileAttributes.ReparsePoint)!=0) throw new InvalidDataException(HasLink);
                if(entry is FileInfo file) yield return file;
                else foreach(var below in Walk(entry.FullName)) yield return below;
            }
        }
        static List<string> UnpackWithTar(string archivePath,string into,CancellationToken cancel) {
            const int maxFiles=200000;
            string tar=Path.Combine(Environment.SystemDirectory,"tar.exe");
            if(!File.Exists(tar)) tar="tar.exe";
            // Pass 1: inspect member list before writing a single byte to disk.
            string listing=RunTar(tar,new[]{"-tf",archivePath},cancel);
            int count=0;
            foreach(string rawLine in listing.Split(new[]{'\r','\n'},StringSplitOptions.RemoveEmptyEntries)) {
                cancel.ThrowIfCancellationRequested();
                string name=rawLine.Replace('\\','/');
                if(name.EndsWith("/",StringComparison.Ordinal) || name.Length==0) continue;
                while(name.StartsWith("./",StringComparison.Ordinal)) name=name.Substring(2);
                if(!ModPaths.Safe(name)) {
                    if(name.Split('/').Contains("..") || name.StartsWith("/",StringComparison.Ordinal) || name.Contains(":"))
                        throw new InvalidDataException("This archive has a file that would leave its folder. Nothing was installed.");
                }
                if(++count>maxFiles) throw new InvalidDataException("This archive has too many files.");
            }
            // The names do not say what an entry is. A link would lead what is unpacked, or what is
            // read back, out of the folder: refused before anything is written, and looked for again after.
            foreach(string line in RunTar(tar,new[]{"-tvf",archivePath},cancel).Split(new[]{'\r','\n'},StringSplitOptions.RemoveEmptyEntries))
                if("lhbcps".IndexOf(line[0])>=0) throw new InvalidDataException(HasLink);
            // Pass 2: extract cleanly into staging directory and validate extracted files.
            Directory.CreateDirectory(into);
            long least=Math.Min(KeepFree,Free(into)/2);
            Action small=()=>{
                long there=0; foreach(var file in Walk(into)) { file.Refresh(); if(file.Exists) there+=file.Length; }
                if(there>MostUnpacked) throw new InvalidDataException(TooLarge);
                if(Free(into)<least) throw new InvalidDataException("This mod does not fit on the drive. Nothing was installed.");
            };
            RunTar(tar,new[]{"-xf",archivePath,"-C",into},cancel,small);
            var names=new List<string>(); long total=0;
            foreach(var info in Walk(into)) {
                cancel.ThrowIfCancellationRequested();
                total+=info.Length;
                if(total>MostUnpacked) throw new InvalidDataException(TooLarge);
                string rel=Path.GetRelativePath(into,info.FullName).Replace('\\','/');
                if(ModPaths.Safe(rel)) names.Add(rel);
            }
            return names;
        }
        /// `look` is called again and again while it runs; what it throws ends tar.
        static string RunTar(string tar,string[] args,CancellationToken cancel,Action look=null) {
            var psi=new System.Diagnostics.ProcessStartInfo(tar) { UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true, RedirectStandardError=true, StandardOutputEncoding=Install.Utf8, StandardErrorEncoding=Install.Utf8 };
            foreach(string a in args) psi.ArgumentList.Add(a);
            using(var p=System.Diagnostics.Process.Start(psi) ?? throw new IOException("Windows archive tool (tar.exe) could not start.")) {
                var outTask=p.StandardOutput.ReadToEndAsync();
                var errTask=p.StandardError.ReadToEndAsync();
                var since=System.Diagnostics.Stopwatch.StartNew(); long next=0;
                while(!p.WaitForExit(50)) {
                    try {
                        cancel.ThrowIfCancellationRequested();
                        if(look==null || since.ElapsedMilliseconds<next) continue;
                        // Often while the folder is small, and never most of the time.
                        long began=since.ElapsedMilliseconds;
                        try { look(); } catch(IOException) { } catch(UnauthorizedAccessException) { } // a file tar is busy with
                        next=since.ElapsedMilliseconds+Math.Min(5000,(since.ElapsedMilliseconds-began)*10);
                    } catch { try { p.Kill(true); p.WaitForExit(5000); } catch { } throw; }
                }
                string stdout=outTask.GetAwaiter().GetResult(), stderr=errTask.GetAwaiter().GetResult();
                if(p.ExitCode!=0) throw new InvalidDataException("Could not unpack "+Path.GetFileName(args[1])+": "+(String.IsNullOrWhiteSpace(stderr) ? "archive format error." : stderr.Trim()));
                return stdout;
            }
        }
        static bool ZipExtension(string path) { return path.EndsWith(".zip",StringComparison.OrdinalIgnoreCase); }
        /// The zip in a setup program: from its first local header whose archive reads.
        static Stream After(FileStream file) {
            var all=new byte[file.Length]; file.ReadExactly(all,0,all.Length);
            for(int i=0;(i=IndexOf(all,i))>=0;i++) {
                try { var part=new MemoryStream(all,i,all.Length-i,false); using(var probe=new ZipArchive(part,ZipArchiveMode.Read,true)) if(probe.Entries.Count>0 && probe.Entries[0].Length>0) return new MemoryStream(all,i,all.Length-i,false); }
                catch(InvalidDataException) { }
            }
            throw new InvalidDataException("This setup program has no files to unpack.");
        }
        static int IndexOf(byte[] all,int from) { int at=all.AsSpan(from).IndexOf(new byte[]{0x50,0x4B,3,4}); return at<0 ? -1 : from+at; }

        // ---- Pictures -------------------------------------------------------------------------

        readonly Dictionary<string,string> pictures=new Dictionary<string,string>(StringComparer.Ordinal);
        readonly HashSet<string> asked=new HashSet<string>(StringComparer.Ordinal);
        readonly SemaphoreSlim fetching=new SemaphoreSlim(4);
        /// `url`'s picture as a small data: address once it is here; null until then, or without one.
        /// `none`: there is no picture to be had at that address.
        /// `whole`: the picture fits inside the size; otherwise it fills it and its edges are cut.
        internal string Picture(string url,int width,int height,out bool none,bool whole=false) {
            none=String.IsNullOrEmpty(url) || !url.StartsWith("https://",StringComparison.Ordinal);
            if(none) return null;
            string key=width+"x"+height+(whole?"w":"")+"|"+url;
            lock(pictures) {
                if(pictures.TryGetValue(key,out string have)) { none=have==null; return have; }
                if(!asked.Add(key)) return null;
            }
            ThreadPool.QueueUserWorkItem(_=>{
                string made=null;
                fetching.Wait();
                try { made=Make(url,width,height,key,whole); } catch(Exception e) when(Ordinary(e) || e is System.Runtime.InteropServices.ExternalException || e is OutOfMemoryException) { }
                finally { fetching.Release(); }
                lock(pictures) { if(pictures.Count>400) { pictures.Clear(); asked.Clear(); asked.Add(key); } pictures[key]=made; }
            });
            return null;
        }
        string Make(string url,int width,int height,string key,bool whole) {
            string file=Path.Combine(folder,"pictures",CacheName(key)+".jpg");
            if(!File.Exists(file) || DateTime.UtcNow-File.GetLastWriteTimeUtc(file)>TimeSpan.FromDays(14)) {
                byte[] bytes;
                using(var response=Get(url,TimeSpan.FromSeconds(20))) {
                    if(!response.IsSuccessStatusCode) return null;
                    bytes=Body(response,24<<20,TimeSpan.FromSeconds(40));
                }
                // Decoded and drawn again here: the page never gets a downloaded file as it came.
                using(var input=new MemoryStream(bytes))
                using(var picture=WebP.Is(bytes) ? WebP.Read(bytes,80_000_000) : System.Drawing.Image.FromStream(input,false,true)) {
                    if((long)picture.Width*picture.Height>80_000_000) return null;
                    double across=(double)width/picture.Width, down=(double)height/picture.Height, scale=Math.Min(1,whole ? Math.Min(across,down) : Math.Max(across,down));
                    int w=Math.Max(1,(int)(picture.Width*scale)), h=Math.Max(1,(int)(picture.Height*scale));
                    int cw=Math.Min(w,width), ch=Math.Min(h,height);
                    using(var small=new System.Drawing.Bitmap(cw,ch)) {
                        using(var g=System.Drawing.Graphics.FromImage(small)) {
                            g.Clear(System.Drawing.Color.FromArgb(0x19,0x16,0x28));
                            g.InterpolationMode=System.Drawing.Drawing2D.InterpolationMode.HighQualityBicubic;
                            g.PixelOffsetMode=System.Drawing.Drawing2D.PixelOffsetMode.HighQuality;
                            g.DrawImage(picture,(cw-w)/2,(ch-h)/2,w,h);
                        }
                        Directory.CreateDirectory(Path.GetDirectoryName(file));
                        var jpeg=System.Drawing.Imaging.ImageCodecInfo.GetImageEncoders().First(x=>x.MimeType=="image/jpeg");
                        using(var options=new System.Drawing.Imaging.EncoderParameters(1)) {
                            options.Param[0]=new System.Drawing.Imaging.EncoderParameter(System.Drawing.Imaging.Encoder.Quality,82L);
                            string part=file+"."+Guid.NewGuid().ToString("N")+".tmp";
                            small.Save(part,jpeg,options); File.Move(part,file,true);
                        }
                    }
                }
            }
            return "data:image/jpeg;base64,"+Convert.ToBase64String(File.ReadAllBytes(file));
        }
    }
}
