using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;

namespace Liveleek {
    // The benchmark's download without the internet: a made-up save in a made-up zip, answers that the
    // test gives in the network's place, and scratch folders. `--bench-save-real <report>` is the one
    // thing here that asks GitHub, and only when it is started by hand.
    internal static class BenchmarkSaveTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Benchmark's download: "+message); }
        const string Raw="https://raw.githubusercontent.com/made/up/save.zip";

        /// Answers in the network's place, and what was asked.
        sealed class Answers : HttpMessageHandler {
            internal static readonly List<string> Asked=new List<string>();
            readonly Func<HttpRequestMessage,HttpResponseMessage> give;
            internal Answers(Func<HttpRequestMessage,HttpResponseMessage> give) { this.give=give; }
            protected override Task<HttpResponseMessage> SendAsync(HttpRequestMessage request,CancellationToken cancel) {
                lock(Asked) Asked.Add(request.Method+" "+request.RequestUri+" ["+String.Join("; ",request.Headers.Select(h=>h.Key+": "+String.Join(",",h.Value)))+"]");
                return Task.Run(()=>give(request),cancel);
            }
        }
        static void Net(Func<HttpRequestMessage,HttpResponseMessage> give) { BenchmarkSave.Network=()=>new Answers(give); }
        static int Asks { get { lock(Answers.Asked) return Answers.Asked.Count; } }
        static HttpResponseMessage Give(byte[] bytes) { return new HttpResponseMessage(HttpStatusCode.OK) { Content=new ByteArrayContent(bytes) }; }
        static HttpResponseMessage Code(int code,string to=null) { var r=new HttpResponseMessage((HttpStatusCode)code) { Content=new ByteArrayContent(new byte[0]) }; if(to!=null) r.Headers.TryAddWithoutValidation("Location",to); return r; }
        /// Bytes without a length said beforehand; after `first` of them it waits for `go`, then goes on or breaks.
        sealed class Slow : Stream {
            readonly byte[] all; readonly int first; readonly WaitHandle go; readonly bool broken; int at;
            internal Slow(byte[] all,int first=Int32.MaxValue,WaitHandle go=null,bool broken=false) { this.all=all; this.first=first; this.go=go; this.broken=broken; }
            public override async ValueTask<int> ReadAsync(Memory<byte> buffer,CancellationToken cancel=default) {
                if(at>=first) { while(go!=null && !go.WaitOne(0)) await Task.Delay(5,cancel).ConfigureAwait(false); if(broken) throw new IOException("the line is gone"); }
                int n=Math.Min(buffer.Length,(at<first ? Math.Min(first,all.Length) : all.Length)-at); all.AsMemory(at,n).CopyTo(buffer); at+=n; return n;
            }
            public override Task<int> ReadAsync(byte[] buffer,int offset,int count,CancellationToken cancel) { return ReadAsync(buffer.AsMemory(offset,count),cancel).AsTask(); }
            public override int Read(byte[] buffer,int offset,int count) { return ReadAsync(buffer,offset,count,CancellationToken.None).GetAwaiter().GetResult(); }
            public override bool CanRead => true; public override bool CanSeek => false; public override bool CanWrite => false; public override long Length => throw new NotSupportedException();
            public override long Position { get => at; set => throw new NotSupportedException(); }
            public override void Flush() { } public override long Seek(long o,SeekOrigin s) => throw new NotSupportedException(); public override void SetLength(long v) => throw new NotSupportedException();
            public override void Write(byte[] b,int o,int c) => throw new NotSupportedException();
        }
        static HttpResponseMessage Give(Stream bytes) { return new HttpResponseMessage(HttpStatusCode.OK) { Content=new StreamContent(bytes) }; }

        static string Hash(byte[] bytes) { using(var s=new MemoryStream(bytes,false)) return PackageUpdate.Hash(s); }
        static byte[] Zip(IEnumerable<(string Name,byte[] Bytes,int Kind)> entries) {
            var all=new MemoryStream();
            using(var zip=new ZipArchive(all,ZipArchiveMode.Create,true)) foreach(var e in entries) {
                var made=zip.CreateEntry(e.Name); made.ExternalAttributes=unchecked(e.Kind<<16);
                using(var to=made.Open()) to.Write(e.Bytes,0,e.Bytes.Length);
            }
            return all.ToArray();
        }
        /// The made-up save: laid out as the real one, with the same name, and with bytes of its own.
        static List<(string Name,byte[] Bytes,int Kind)> Entries(string scratch,string label="Gone Fishing") {
            string at=Path.Combine(scratch,"made-"+Guid.NewGuid().ToString("N")), title=Path.Combine(at,SaveSearch.Title);
            SaveSamples.Write(title,"Player",4,Encoding.ASCII.GetBytes("the downloaded player")); SaveSamples.Write(title,"SARC0000",1,SaveSamples.Header(label,12,0,Made));
            var entries=Directory.GetFiles(at,"*",SearchOption.AllDirectories).Select(f=>(Path.GetRelativePath(at,f).Replace('\\','/'),File.ReadAllBytes(f),0x81A4)).ToList();
            entries.Insert(0,("save.json",Encoding.ASCII.GetBytes("{}"),0x81A4)); Directory.Delete(at,true); return entries;
        }
        static BenchmarkPin PinOf(byte[] zip,IEnumerable<(string Name,byte[] Bytes,int Kind)> files) {
            return new BenchmarkPin { Url="https://github.com/made/up/raw/save.zip", Page=BenchmarkSave.Rbench.Page, Title="Gone Fishing", Saved=Made, Bytes=zip.Length, Sha256=Hash(zip), Hosts=BenchmarkSave.Rbench.Hosts,
                Files=files.Select(f=>(f.Name,f.Bytes.Length,Hash(f.Bytes))).ToArray() };
        }
        static readonly DateTime Made=new DateTime(2026,12,18,0,38,0,DateTimeKind.Utc);
        static byte[] good;

        static string Root(Install install) { return BenchmarkRun.Root(install); }
        static bool Clean(Install install) { return !Directory.Exists(Root(install)) || Directory.GetFileSystemEntries(Root(install)).All(f=>Path.GetFileName(f)=="rbench-save-1" || Path.GetFileName(f).StartsWith("run-")); }
        static void Get(Install install) { BenchmarkSave.Fetch(install,_=>{ },CancellationToken.None); }
        static bool Ready(Install install) { return BenchmarkSave.Look(install,true)==BenchmarkSave.State.Ready; }
        /// What a download that must fail says. Nothing of it may be left.
        static string Fails(Install install,string what,CancellationToken cancel=default) {
            try { BenchmarkSave.Fetch(install,_=>{ },cancel); }
            catch(Exception e) when(e is IOException || e is InvalidDataException || e is InvalidOperationException || e is OperationCanceledException) {
                Require(BenchmarkSave.Look(install,true)==BenchmarkSave.State.None && Clean(install),what+": something was left"); return e.Message;
            }
            throw new Exception("Benchmark's download: "+what+" was accepted.");
        }
        static Install New(string root,string name) { var i=new Install(Path.Combine(root,name)); Directory.CreateDirectory(i.Root); return i; }

        internal static readonly (string Name,Action<string> Run)[] Cases={
            ("network",Network), ("wrong-zip",WrongZip), ("whole",Whole), ("ended",Ended), ("damaged",Damaged), ("two",Two), ("disk",Disk), ("stop",Stop),
            ("removed",Removed), ("made-in-it",MadeInIt), ("lock",LockFile), ("run",FlownFrom), ("not-offered",NotOffered), ("kept-by-update",KeptByUpdate), ("window",Window)
        };

        /// Every answer that is not the file, and none is followed anywhere else.
        static void Network(string root) {
            var install=New(root,"i"); int asked;
            void Says(string what,Func<HttpRequestMessage,HttpResponseMessage> give,string words) { Net(give); string said=Fails(install,what); Require(said.Contains(words) && said.EndsWith("Nothing was installed."),what+": "+said); }
            var longer=good.Append((byte)0).ToArray(); var other=(byte[])good.Clone(); other[other.Length/2]^=1;
            Says("a size that differs",_=>Give(longer),"not the one"); Says("a shorter file",_=>Give(good.Take(good.Length-1).ToArray()),"not the one");
            Says("more than expected, without a length",_=>Give(new Slow(longer)),"not the one"); Says("less than expected, without a length",_=>Give(new Slow(good.Take(200).ToArray())),"broke off");
            Says("another hash",_=>Give(other),"not the one"); Says("a page instead",_=>Give(Encoding.ASCII.GetBytes("<html>")),"not the one");
            Says("a line that breaks",_=>Give(new Slow(good,100,null,true)),"broke off"); Says("no network",_=>throw new HttpRequestException("no such host"),"could not be reached");
            Says("a file that is gone",_=>Code(404),"no longer on GitHub"); Says("a server in trouble",_=>Code(503),"code 503"); Says("too many requests",_=>Code(429),"code 429");
            foreach(string to in new[]{ "https://example.com/save.zip","http://raw.githubusercontent.com/save.zip","https://raw.githubusercontent.com.example.com/x","https://github.com@example.com/x","https://raw.githubusercontent.com:8443/x","//example.com/x","file:///C:/x","https://user@github.com/x" }) {
                asked=Asks; Says("a redirect to "+to,_=>Code(302,to),"address"); Require(Asks==asked+1,"a redirect to "+to+" was followed");
            }
            asked=Asks; Says("redirects without an end",_=>Code(302,"/again"),"address"); Require(Asks==asked+4,"redirects were followed "+(Asks-asked)+" times"); Says("a redirect to nowhere",_=>Code(302),"not the one");
            var patience=BenchmarkSave.Patience; BenchmarkSave.Patience=TimeSpan.FromMilliseconds(300);
            try { using(var never=new ManualResetEvent(false)) Says("a server that stops",_=>Give(new Slow(good,100,never)),"too long"); } finally { BenchmarkSave.Patience=patience; }
            // The usual way: github.com sends on to the other one of the two. Nothing about the player.
            lock(Answers.Asked) Answers.Asked.Clear();
            Net(r=>r.RequestUri.Host=="github.com" ? Code(302,Raw) : Give(good)); Get(install); Require(Ready(install) && Clean(install),"the usual way");
            Require(String.Join("|",Answers.Asked)=="GET "+BenchmarkSave.Pin.Url+" [User-Agent: Liveleek-Launcher]|GET "+Raw+" [User-Agent: Liveleek-Launcher]","what is asked: "+String.Join("|",Answers.Asked));
            asked=Asks; Get(install); Require(Asks==asked,"it is fetched again although it is there");
            using(var real=(SocketsHttpHandler)BenchmarkSave.Real()) Require(!real.AllowAutoRedirect && !real.UseCookies,"the real network follows redirects by itself");
            Require(BenchmarkSave.Rbench.Url.StartsWith("https://github.com/PoolBoyVI/rbench-save/raw/") && BenchmarkSave.Rbench.Files.All(f=>ModPaths.Safe(f.Name) && PackageUpdate.ValidChecksum(f.Sha256)),"the pinned file");
        }
        /// A zip with the right hash is still unpacked only as far as it is what it should be.
        static void WrongZip(string root) {
            var install=New(root,"i"); var pin=BenchmarkSave.Pin; var files=Entries(root); var tail=files.Count-1; string outside=Path.Combine(root,"i","benchmark","outside");
            void Says(string what,IEnumerable<(string Name,byte[] Bytes,int Kind)> entries,IEnumerable<(string Name,byte[] Bytes,int Kind)> expected=null,byte[] whole=null) {
                var zip=whole ?? Zip(entries); BenchmarkSave.Pin=PinOf(zip,expected ?? files); Net(_=>Give(zip)); string said=Fails(install,what);
                Require(said.EndsWith("Nothing was installed.") && !File.Exists(outside),what+": "+said);
            }
            try {
                var x=Encoding.ASCII.GetBytes("x"); var changed=(byte[])files[tail].Bytes.Clone(); changed[0]^=1;
                foreach(string name in new[]{ "../../outside","..\\..\\outside","/outside","C:/outside",files[tail].Name+"/../outside","a:b" }) {
                    Says("an entry "+name,files.Take(tail).Append((name,x,0x81A4))); Says("an expected entry "+name,files.Append((name,x,0x81A4)),files.Append((name,x,0x81A4)));
                }
                Says("one file more",files.Append(("7952987A/more",x,0x81A4))); Says("one file less",files.Take(tail)); Says("one file twice",files.Take(tail).Append(files[0])); Says("another name's case",files.Take(tail).Append((files[tail].Name.ToUpperInvariant(),files[tail].Bytes,0x81A4)));
                Says("a link",files.Take(tail).Append((files[tail].Name,files[tail].Bytes,0xA1FF))); Says("other bytes in it",files.Take(tail).Append((files[tail].Name,changed,0x81A4)));
                Says("a longer file in it",files.Take(tail).Append((files[tail].Name,files[tail].Bytes.Append((byte)0).ToArray(),0x81A4))); Says("no zip at all",null,null,x);
                var named=Entries(root,"Another Save"); Says("a save of another name",named,named);
                var torn=files.Select(f=>f.Name.EndsWith("/manifest") ? (f.Name,x,f.Kind) : f).ToList(); Says("a save that cannot be opened",torn,torn);
            } finally { BenchmarkSave.Pin=pin; }
        }
        static void Whole(string root) {
            var install=New(root,"i"); Net(_=>Give(good)); int last=0, calls=0; BenchmarkSave.Fetch(install,n=>{ Require(n>=last,"the progress goes back"); last=n; calls++; },CancellationToken.None);
            Require(Ready(install) && last==good.Length && calls>0 && Clean(install),"the download");
            Require(Directory.GetFiles(BenchmarkSave.Place(install),"*",SearchOption.AllDirectories).Length==BenchmarkSave.Pin.Files.Length,"other files than expected");
            // A folder on a long path.
            var far=New(root,String.Join("\\",Enumerable.Repeat(new string('d',60),4))); Get(far); Require(Ready(far) && Clean(far),"a long path");
        }
        static void Copy(string from,string to) {
            Directory.CreateDirectory(to);
            foreach(string d in Directory.GetDirectories(from)) Copy(d,Path.Combine(to,Path.GetFileName(d)));
            foreach(string f in Directory.GetFiles(from)) if(Path.GetExtension(f)!=".lock") File.Copy(f,Path.Combine(to,Path.GetFileName(f)));
        }
        static void Spoil(Install install,bool quietly=false) {
            string file=BenchmarkSave.At(BenchmarkSave.Place(install),BenchmarkSave.Pin.Files.Last(f=>f.Name.EndsWith("/0")).Name); var when=File.GetLastWriteTimeUtc(file);
            var bytes=File.ReadAllBytes(file); bytes[bytes.Length-1]^=1; File.WriteAllBytes(file,bytes); if(quietly) File.SetLastWriteTimeUtc(file,when);
        }
        /// The launcher is ended at every step, of a first download, of one over a damaged one and of
        /// removing it: afterwards it is there whole, or it is not there.
        static void Ended(string root) {
            int n=0; Net(_=>Give(good));
            foreach(string what in new[]{ "first","again","remove" }) {
                var install=New(root,what); var left=new List<(string Step,Install At)>();
                if(what!="first") Get(install); if(what=="again") Spoil(install);
                BenchmarkSave.Step=step=>{ var dead=new Install(Path.Combine(root,"dead-"+(++n))); Copy(Root(install),Root(dead)); left.Add((step,dead)); };
                try { if(what=="remove") BenchmarkSave.Remove(install); else Get(install); } finally { BenchmarkSave.Step=null; }
                Require(left.Count>=(what=="remove" ? 2 : what=="again" ? BenchmarkSave.Pin.Files.Length+4 : BenchmarkSave.Pin.Files.Length+3),what+": "+left.Count+" steps");
                foreach(var (step,dead) in left) {
                    var state=BenchmarkSave.Look(dead,true); bool whole=step=="placed" || what=="remove" && step=="made", damaged=what=="again" && step!="placed" && step!="old away";
                    Require(state==(whole ? BenchmarkSave.State.Ready : damaged ? BenchmarkSave.State.Damaged : BenchmarkSave.State.None),what+", ended at "+step+": "+state);
                    Require((BenchmarkSave.Refusal(dead)==null)==whole,what+", ended at "+step+": a run could start");
                    BenchmarkSave.Tidy(dead); Require(Clean(dead),what+", ended at "+step+": not swept away"); Get(dead); Require(Ready(dead) && Clean(dead),what+", ended at "+step+": not to be mended");
                }
            }
        }
        static void Damaged(string root) {
            Net(_=>Give(good)); int n=0; string file=BenchmarkSave.Pin.Files.Last().Name;
            void Case(string what,Action<Install,string> harm,bool shown=true) {
                var install=New(root,"d"+(++n)); Get(install); Require(BenchmarkSave.Look(install)==BenchmarkSave.State.Ready,"not ready"); string at=BenchmarkSave.At(BenchmarkSave.Place(install),file);
                harm(install,at); if(shown) Require(BenchmarkSave.Look(install)==BenchmarkSave.State.Damaged,what+" is not seen");
                Require(BenchmarkSave.Refusal(install)==BenchmarkSave.Broken && BenchmarkSave.Look(install)==BenchmarkSave.State.Damaged,what+" could be flown from"); Get(install); Require(Ready(install) && Clean(install),what+" is not mended");
            }
            Case("a changed file",(i,_)=>Spoil(i)); Case("a changed file with the same time",(i,_)=>Spoil(i,true),false); Case("a file that is gone",(_,f)=>File.Delete(f)); Case("a cut file",(_,f)=>File.WriteAllBytes(f,new byte[1])); Case("an empty folder",(i,_)=>{ Directory.Delete(BenchmarkSave.Place(i),true); Directory.CreateDirectory(BenchmarkSave.Place(i)); });
            Case("a link inside",(i,f)=>{ string d=Path.GetDirectoryName(f), away=Path.Combine(root,"away"+n); Directory.Move(d,away); SaveTests.Junction(d,away); },false);
            Case("a file in its place",(i,_)=>{ Directory.Delete(BenchmarkSave.Place(i),true); File.WriteAllText(BenchmarkSave.Place(i),"x"); });
            // Held by another program: not a run, and not called damaged. What lies beside the files does no harm.
            var held=New(root,"held"); Get(held); string one=BenchmarkSave.At(BenchmarkSave.Place(held),file); using(new FileStream(one,FileMode.Open,FileAccess.Read,FileShare.None)) {
                Require(BenchmarkSave.Refusal(held)==BenchmarkSave.Held,"a file that is held"); int asked=Asks; string said=null; try { Get(held); } catch(InvalidOperationException e) { said=e.Message; } Require(said==BenchmarkSave.Held && Asks==asked,"one that is held is fetched again: "+said);
            }
            Require(Ready(held),"after it was let go");
            File.WriteAllText(Path.Combine(BenchmarkSave.Place(held),"desktop.ini"),"x"); Require(Ready(held),"a file beside it");
        }
        static void Two(string root) {
            var install=New(root,"i"); Net(_=>{ Thread.Sleep(30); return Give(good); });
            for(int round=0;round<5;round++) {
                var said=new List<string>(); using(var gate=new Barrier(4)) {
                    var all=Enumerable.Range(0,4).Select(_=>new Thread(()=>{ gate.SignalAndWait(); try { Get(install); } catch(Exception e) { lock(said) said.Add(e.Message); } })).ToList(); all.ForEach(t=>t.Start()); all.ForEach(t=>t.Join());
                }
                Require(Ready(install) && Clean(install) && said.Count<4 && said.All(s=>s.StartsWith("Another Liveleek window")),"several at once: "+String.Join(" | ",said)); BenchmarkSave.Remove(install); Require(BenchmarkSave.Look(install)==BenchmarkSave.State.None && Clean(install),"removed");
            }
            // While one is at it, neither a second nor the tidying of a third touches its work.
            string seen=null; BenchmarkSave.Step=step=>{ if(step!="checked") return; BenchmarkSave.Step=null; BenchmarkSave.Tidy(install); try { Get(install); } catch(InvalidOperationException e) { seen=e.Message; } try { BenchmarkSave.Remove(install); } catch(InvalidOperationException e) { seen+="|"+e.Message; } };
            try { Get(install); } finally { BenchmarkSave.Step=null; } Require(Ready(install) && seen.Split('|').Length==2 && seen.Split('|').All(s=>s.StartsWith("Another Liveleek window")),"beside another: "+seen);
        }
        /// Full, read-only, or something in the way, at every step.
        static void Disk(string root) {
            var install=New(root,"i"); Net(_=>Give(good)); int steps=0; BenchmarkSave.Step=_=>steps++; try { Get(install); } finally { BenchmarkSave.Step=null; } BenchmarkSave.Remove(install);
            for(int stop=1;stop<steps;stop++) foreach(bool full in new[]{ true,false }) {
                int at=0; BenchmarkSave.Step=_=>{ if(++at==stop) throw full ? new IOException("There is not enough space on the disk.") : new UnauthorizedAccessException("Access is denied."); };
                try { string said=Fails(install,"a disk that refuses at step "+stop); Require(said.StartsWith("The save could not be stored: ") && said.Contains(full ? "enough space" : "denied"),"the disk's words: "+said); } finally { BenchmarkSave.Step=null; }
            }
            var blocked=New(root,"blocked"); File.WriteAllText(Root(blocked),"a file in the way"); int asked=Asks;
            try { Get(blocked); Require(false,"a folder that cannot be made was used"); } catch(IOException e) { Require(e.Message.StartsWith("The save could not be stored"),"a folder that cannot be made: "+e.Message); } Require(Asks==asked && BenchmarkSave.Look(blocked)==BenchmarkSave.State.None,"it asked the network without a place for the file");
            var linked=New(root,"linked"); string away=Path.Combine(root,"away"); Directory.CreateDirectory(away); SaveTests.Junction(Root(linked),away);
            try { Get(linked); Require(false,"a linked folder was used"); } catch(InvalidOperationException e) { Require(e.Message.Contains("is a link"),"a linked folder: "+e.Message); } Require(Directory.GetFileSystemEntries(away).Length==0,"it wrote through a link"); Directory.Delete(Root(linked));
        }
        static void Stop(string root) {
            var install=New(root,"i");
            using(var never=new ManualResetEvent(false)) using(var stop=new CancellationTokenSource()) { Net(_=>Give(new Slow(good,100,never))); stop.CancelAfter(150); Fails(install,"a download that was cancelled",stop.Token); }
            using(var stop=new CancellationTokenSource()) { Net(_=>Give(good)); BenchmarkSave.Step=s=>{ if(s=="checked") stop.Cancel(); }; try { Fails(install,"one that was cancelled at the last moment",stop.Token); } finally { BenchmarkSave.Step=null; } }
        }
        static void Removed(string root) {
            var install=New(root,"i"); Net(_=>Give(good)); Get(install); string run=Path.Combine(Root(install),"run-20261222-101010","results","result.json"); Install.Write(run,"{}");
            string file=BenchmarkSave.At(BenchmarkSave.Place(install),BenchmarkSave.Pin.Files.Last().Name);
            using(new FileStream(file,FileMode.Open,FileAccess.Read,FileShare.Read)) try { BenchmarkSave.Remove(install); } catch(IOException e) { Require(e.Message.Contains("could not be removed") && Clean(install),"one that is held: "+e.Message); }
            if(!Directory.Exists(BenchmarkSave.Place(install))) Get(install);
            Require(Ready(install),"half of it was removed"); BenchmarkSave.Remove(install); Require(BenchmarkSave.Look(install)==BenchmarkSave.State.None && Clean(install) && File.Exists(run),"removing it");
            try { BenchmarkSave.Remove(install); Require(false,"nothing was removed"); } catch(InvalidOperationException) { }
        }
        /// What a game that played from the stored save leaves in it: a new version, the old one gone. The save's file.
        static string Played(string data,string label="My own progress",int version=2) {
            string title=Path.Combine(data,SaveSearch.Title), old=Path.Combine(title,"saves",SaveSearch.User,SaveSamples.Service,SaveSearch.ContainerFolder("SARC0000"),"v1"); if(Directory.Exists(old)) Directory.Delete(old,true);
            return Path.Combine(SaveSamples.Write(title,"SARC0000",version,SaveSamples.Header(label,30,0,new DateTime(2026,12,23,20,0,0,DateTimeKind.Utc))),"0");
        }
        static List<string> Labels(string root) { return Directory.GetDirectories(root,"SARC*",SearchOption.AllDirectories).Select(SaveSearch.ReadContainer).Where(s=>s?.Loads==true).Select(s=>s.Label).ToList(); }
        /// Saves that somebody made in the stored one's folder are never deleted, whatever is pressed and
        /// wherever the launcher ends meanwhile.
        static void MadeInIt(string root) {
            Net(_=>Give(good)); int n=0;
            foreach(string how in new[]{ "played","beside","same names" }) foreach(bool remove in new[]{ true,false }) {
                var install=New(root,"k"+(++n)); Get(install); string place=BenchmarkSave.Place(install), what=how+(remove ? ", removed" : ", fetched again");
                Action make=()=>{ if(how=="beside") { SaveSamples.Write(Path.Combine(place,SaveSearch.Title),"SARC0005",1,SaveSamples.Header("My own progress",10,5,DateTime.UtcNow)); if(!remove) Spoil(install); } else Played(place,"My own progress",how=="played" ? 2 : 1); };
                make(); Require(BenchmarkSave.Kept(install)==null,"kept before anything was removed");
                // The launcher is ended at every step.
                var left=new List<(string Step,Install At)>(); BenchmarkSave.Step=step=>{ var dead=new Install(Path.Combine(root,"dead-"+n+"-"+left.Count)); Copy(Root(install),Root(dead)); left.Add((step,dead)); };
                try { if(remove) BenchmarkSave.Remove(install); else Get(install); } finally { BenchmarkSave.Step=null; }
                Require(BenchmarkSave.Look(install,true)==(remove ? BenchmarkSave.State.None : BenchmarkSave.State.Ready) && BenchmarkSave.Kept(install)!=null && Labels(BenchmarkSave.Kept(install)).Contains("My own progress") && !Directory.GetDirectories(Root(install),"rbench-save-work-*").Any(),what+": the save is gone");
                foreach(var (step,dead) in left) { BenchmarkSave.Tidy(dead); Get(dead); if(Directory.Exists(BenchmarkSave.Place(dead)) && !Labels(Root(dead)).Contains("My own progress")) Require(false,what+", ended at "+step+": the save is gone"); Require(Labels(Root(dead)).Contains("My own progress") && Ready(dead),what+", ended at "+step); }
                // Twice in one second: the first stays too.
                if(!remove) { make(); if(BenchmarkSave.Look(install,true)==BenchmarkSave.State.Ready) BenchmarkSave.Remove(install); else Get(install); Require(Directory.GetDirectories(Root(install),"rbench-save-kept-*").Length==2,what+": the second took the place of the first"); }
                // It can be copied from there, but not used in place.
                var p=new BenchmarkTests.Place(root,"q"+n); using(var host=new Launcher(p.Install,p.Profile,null,true)) host.SavesAdd(BenchmarkSave.Kept(install));
            }
            // The last step fails: the one that was there is back.
            var back=New(root,"back"); Get(back); string mine=Played(BenchmarkSave.Place(back)); BenchmarkSave.Step=s=>{ if(s=="old away") throw new IOException("There is not enough space on the disk."); };
            try { Get(back); Require(false,"a step that failed was passed over"); } catch(IOException) { } finally { BenchmarkSave.Step=null; } Require(File.Exists(mine) && BenchmarkSave.Kept(back)==null && Clean(back),"it is not as it was before");
            // Files marked read-only go too, and what is behind a link stays.
            var marked=New(root,"marked"); Get(marked); foreach(string f in Directory.GetFiles(BenchmarkSave.Place(marked),"*",SearchOption.AllDirectories)) File.SetAttributes(f,FileAttributes.ReadOnly);
            string away=Path.Combine(root,"away"), theirs=Path.Combine(away,"save"); Install.Write(theirs,"x"); File.SetAttributes(theirs,FileAttributes.ReadOnly); SaveTests.Junction(Path.Combine(BenchmarkSave.Place(marked),"link"),away);
            BenchmarkSave.Remove(marked); Require(Directory.GetFileSystemEntries(Root(marked)).Length==0 && File.Exists(theirs) && (File.GetAttributes(theirs) & FileAttributes.ReadOnly)!=0,"read-only files: "+String.Join("|",Directory.GetFileSystemEntries(Root(marked)))); File.SetAttributes(theirs,FileAttributes.Normal);
        }
        /// The lock file is deleted when it is let go. So never through a link; and a read-only one is no obstacle.
        static void LockFile(string root) {
            var install=New(root,"i"); Net(_=>Give(good)); string file=Path.Combine(Root(install),"rbench-save.lock"), save=Path.Combine(root,"save"); Install.Write(file,"x"); File.SetAttributes(file,FileAttributes.ReadOnly);
            Get(install); Require(Ready(install) && Clean(install),"a read-only lock file"); File.WriteAllText(save,"x");
            // Windows lets only some users make one.
            try { File.CreateSymbolicLink(file,save); } catch(Exception e) when(e is IOException || e is UnauthorizedAccessException) { return; }
            BenchmarkSave.Tidy(install); foreach(Action change in new Action[]{ ()=>BenchmarkSave.Remove(install),()=>Get(install) }) try { change(); Require(false,"a lock file that is a link was used"); } catch(IOException e) { Require(e.Message.Contains("is a link"),"a lock file that is a link: "+e.Message); }
            Require(File.Exists(save) && Ready(install),"a file behind the lock file is gone"); File.Delete(file);
        }
        /// A run gets copies: the downloaded save with its own player record, and the player's settings.
        static void FlownFrom(string root) {
            var p=new BenchmarkTests.Place(root,"p"); Net(_=>Give(good)); BenchmarkRun Make()=>BenchmarkRun.Prepare(p.Install,p.Profile,SaveSearch.Title,false);
            string No(string what) { try { Make().Forget(); } catch(Exception e) when(e is IOException || e is InvalidOperationException) { Require(Clean(p.Install) && (!Directory.Exists(p.Runs) || !Directory.GetDirectories(p.Runs,"run-*").Any()),what+": something was left"); return e.Message; } throw new Exception("Benchmark's download: "+what+" was accepted."); }
            Require(No("without a download")==BenchmarkSave.NotYet,"without a download"); Get(p.Install);
            var before=BenchmarkRun.Listing(p.Install.Data(p.Profile)); string stored=String.Join("|",BenchmarkRun.Listing(BenchmarkSave.Place(p.Install)));
            var run=Make(); string service=Path.Combine(run.Title,SaveSearch.Title,"saves",SaveSearch.User,SaveSamples.Service); string id;
            try {
                Require(String.Join("|",Directory.GetDirectories(service).Select(d=>SaveSearch.ReadContainer(d).Container).OrderBy(x=>x,StringComparer.Ordinal))=="Player|SARC0000|SettingsProfileSettings","what is copied: "+String.Join("|",Directory.GetDirectories(service)));
                Require(SaveSearch.ReadContainer(Path.Combine(service,SaveSearch.ContainerFolder("SARC0000"))).Label=="Gone Fishing" && File.ReadAllText(Path.Combine(service,SaveSearch.ContainerFolder("Player"),"v4","0"))=="the downloaded player" && File.ReadAllText(Path.Combine(service,SaveSearch.ContainerFolder("SettingsProfileSettings"),"v1","0"))=="inert SettingsProfileSettings","whose they are");
                Require(File.Exists(Path.Combine(run.Title,SaveSearch.Title,"storage","profile.bin")) && File.Exists(Path.Combine(run.Title,SaveSearch.Title,"settings.ini")) && run.Whole() && !run.Own && run.Save=="Gone Fishing, published by PoolBoyVI (downloaded)" && run.Notes.Count==0,"what else is copied, and the name: "+run.Save);
                string note=File.ReadAllText(Path.Combine(run.Results,"save.json")); Require(note.Contains("PoolBoyVI") && note.Contains(run.SaveId),"the results do not name the save: "+note); id=run.SaveId;
                // Written to by the game: the stored one stays.
                File.AppendAllText(Path.Combine(service,SaveSearch.ContainerFolder("SARC0000"),"v1","0"),"played on");
            } finally { run.Forget(); }
            Require(Ready(p.Install) && stored==String.Join("|",BenchmarkRun.Listing(BenchmarkSave.Place(p.Install))) && BenchmarkRun.Listing(p.Install.Data(p.Profile)).SequenceEqual(before),"the stored save or the player's changed");
            run=Make(); run.Forget(); Require(run.SaveId==id,"the same save has two marks"); var mine=p.Prepare(); string named=File.ReadAllText(Path.Combine(mine.Results,"save.json")); mine.Forget(); Require(mine.Own && mine.SaveId!=id && mine.SaveId.Length==64 && !named.Contains("Night Shift"),"the player's own save: "+named);
            // Changed or removed while it is copied, and the wrong edition of the game.
            BenchmarkRun.CopyStep=f=>{ if(f.Contains("rbench-save-1") && f.Contains("SARC")) { BenchmarkRun.CopyStep=null; Spoiled(); } }; void Spoiled() { foreach(string f in Directory.GetFiles(p.Runs,"manifest",SearchOption.AllDirectories).Where(f=>f.Contains("run-") && f.Contains("Player"))) File.WriteAllText(f,"x"); }
            try { Require(No("a copy that differs").Contains("changed while it was being copied"),"a copy that differs"); } finally { BenchmarkRun.CopyStep=null; }
            try { BenchmarkRun.Prepare(p.Install,p.Profile,"00000000",false).Forget(); Require(false,"another edition was accepted"); } catch(InvalidOperationException e) { Require(e.Message.Contains("edition"),"another edition: "+e.Message); }
            Spoil(p.Install,true); Require(No("a damaged one")==BenchmarkSave.Broken,"a damaged one is flown from"); Get(p.Install);
            // No save of his own is needed, his settings are.
            foreach(string d in Directory.GetDirectories(p.Service,"SARC*").Append(p.Container("Player"))) Directory.Delete(d,true); Make().Forget();
            string away=Path.Combine(p.At,"away"); Directory.Move(p.Container("SettingsProfileSettings"),away); Require(No("without the game's settings")==BenchmarkRun.SettingsFirst,"without the game's settings");
            Directory.Delete(p.Install.Data(p.Profile),true); Directory.CreateDirectory(p.Install.Data(p.Profile)); Require(No("before the first start of the game")==BenchmarkRun.SettingsFirst,"before the first start of the game");
        }
        /// The search for other builds' saves does not list it, by itself or for a folder picked by hand.
        static void NotOffered(string root) {
            var p=new BenchmarkTests.Place(root,"p"); Net(_=>Give(good)); Get(p.Install); string place=BenchmarkSave.Place(p.Install), nowhere=Path.Combine(root,"nowhere"); Directory.CreateDirectory(nowhere);
            var found=SaveSearch.Find(p.Install.Data(p.Profile),"",SaveSearch.Title,true,TimeSpan.FromSeconds(20),CancellationToken.None,null,new[]{ p.At,Root(p.Install),p.Install.Root },new[]{ nowhere,nowhere,nowhere });
            Require(found.Sets.Count==1 && found.Sets[0].Own && !place.Split('\\').Any(x=>x.Equals("data",StringComparison.OrdinalIgnoreCase) || x.Equals("saves",StringComparison.OrdinalIgnoreCase)),"the search lists it: "+String.Join("|",found.Sets.Select(s=>s.Folder)));
            using(var host=new Launcher(p.Install,p.Profile,null,true)) foreach(string pick in new[]{ place,Path.Combine(place,SaveSearch.Title),Path.Combine(place,SaveSearch.Title,"saves") })
                try { host.SavesAdd(pick); Require(false,"it is listed when it is picked: "+pick); } catch(InvalidOperationException) { }
            p.Profile.Data=place; Require(p.Install.Check(p.Profile)==Install.InRuns,"the game could play on the stored save");
            string via=Path.Combine(root,"via"); SaveTests.Junction(via,place); p.Profile.Data=via; Require(p.Install.Check(p.Profile)==Install.InRuns,"the game could play on the stored save through a link");
            // That of another Liveleek on this PC.
            var other=new BenchmarkTests.Place(root,"other"); other.Profile.Data=place; Require(other.Install.Check(other.Profile)==Install.InRuns,"another Liveleek could play on it");
            using(var host=new Launcher(other.Install,other.Profile,null,true)) foreach(string pick in new[]{ place,via,Path.Combine(place,SaveSearch.Title) }) try { host.SavesAdd(pick); Require(false,"another Liveleek lists it: "+pick); } catch(InvalidOperationException) { }
        }
        static void KeptByUpdate(string root) {
            var install=New(root,"i"); Net(_=>Give(good)); Get(install); File.WriteAllText(Path.Combine(install.Root,"Liveleek.exe"),"old"); Install.Write(Path.Combine(install.Root,"assets","benchmark","old.txt"),"x");
            var next=Encoding.ASCII.GetBytes("new"); string manifest=JsonSerializer.Serialize(new { Format=2, Product="Liveleek", TargetVersion="9.9.9", TargetLauncher=Hash(next), Files=new[]{ new { Path="Liveleek.exe", After=Hash(next) } } });
            var zip=Zip(new[]{ (PackageUpdate.AnyVersionManifest,Encoding.UTF8.GetBytes(manifest),0x81A4),("Liveleek/Liveleek.exe",next,0x81A4) }); string file=Path.Combine(root,"update.zip"); File.WriteAllBytes(file,zip);
            PackageUpdate.Apply(install.Root,file,Hash(zip),_=>{ }); Require(File.ReadAllText(Path.Combine(install.Root,"Liveleek.exe"))=="new" && !File.Exists(Path.Combine(install.Root,"assets","benchmark","old.txt")) && Ready(install),"an update took the download away");
        }

        /// The launcher's side of it: what the page is told, and what every request to it is answered.
        static void Window(string root) {
            var p=new BenchmarkTests.Place(root,"p"); var program=Launcher.BenchmarkProgram; int started=0; string given=null; BenchmarkTests.Files(p.Install); p.Install.Save(p.Profile);
            Launcher.BenchmarkProgram=start=> {
                started++; given=start.EnvironmentVariables["LARP_BENCHMARK"]; File.WriteAllText(Path.Combine(given,"results","result.json"),"{\"format\":\"liveleek-benchmark-1\",\"finished\":true,\"game\":{\"fps\":30}}");
                return new ProcessStartInfo(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System),"cmd.exe"),"/c exit 0") { UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true, RedirectStandardError=true };
            };
            var host=new Launcher(p.Install,p.Profile,null,true); host.StartWeb(new UiState { Tour=UiState.TourNow },false,_=>{ });
            try {
                JsonElement Ask(object request)=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                JsonElement Do(string action)=>Ask(new { kind="benchmark", action }); JsonElement Save(JsonElement s)=>s.GetProperty("benchmark").GetProperty("save"); string State()=>Save(Ask(new { kind="poll" })).GetProperty("state").GetString();
                JsonElement Until(Func<JsonElement,bool> seen,string what) { for(long end=Environment.TickCount64+30000;Environment.TickCount64<end;Thread.Sleep(10)) { Application.DoEvents(); var now=Ask(new { kind="poll" }); if(seen(now)) return now; } throw new Exception("Benchmark's download: "+what+" did not come."); }
                void No(JsonElement now,string what,string words) { Require(now.GetProperty("failed").GetBoolean() && now.GetProperty("message").GetString().Contains(words) && started==0 && !now.GetProperty("running").GetBoolean(),what+": "+now.GetProperty("message").GetString()); }
                // Before it: nothing is asked of the network by itself, and no request gets round the button.
                Net(_=>Give(good)); int asked=Asks; Require(State()=="none" && Save(Ask(new { kind="poll" })).GetProperty("problem").ValueKind==JsonValueKind.Null,"it is there before it was fetched"); No(Do("start"),"a start without it",BenchmarkSave.NotYet);
                Require(Asks==asked && !Directory.Exists(BenchmarkSave.Place(p.Install)),"something was fetched without the button");
                // No network: said, and the player's own save is still a way.
                Net(_=>throw new HttpRequestException("none")); Require(Do("download").GetProperty("message").GetString().StartsWith("Downloading"),"the footer does not say that it is downloading"); var now=Until(s=>Save(s).GetProperty("state").GetString()=="none" && !s.GetProperty("message").GetString().StartsWith("Downloading"),"the end of a download without a network"); Require(Save(now).GetProperty("problem").GetString().Contains("could not be reached") && now.GetProperty("message").GetString()=="The benchmark's save was not downloaded.","no network is not told, or twice: "+now.GetProperty("message")); No(Do("start"),"a start after that",BenchmarkSave.NotYet);
                // While it runs.
                using(var go=new ManualResetEvent(false)) {
                    Net(_=>Give(new Slow(good,good.Length/2,go))); Require(!Do("download").GetProperty("failed").GetBoolean(),"it does not start"); now=Until(s=>Save(s).GetProperty("percent").GetInt32()>40,"the progress"); Require(Save(now).GetProperty("state").GetString()=="downloading" && Save(now).GetProperty("percent").GetInt32()<=50,"the progress: "+Save(now));
                    foreach(string other in new[]{ "start","start-own","download","remove" }) No(Do(other),other+" while it is downloading","Wait until the download");
                    Do("cancel"); now=Until(s=>Save(s).GetProperty("state").GetString()=="none" && s.GetProperty("message").GetString().Contains("cancelled"),"the end of one that was cancelled"); Require(Save(now).GetProperty("problem").ValueKind==JsonValueKind.Null && Clean(p.Install),"what is left of it");
                    Net(_=>Give(new Slow(good,good.Length/2,go))); Do("download"); go.Set(); Until(s=>Save(s).GetProperty("state").GetString()=="ready","the download");
                }
                // The benchmark can be started from Play only, as before.
                Ask(new { kind="navigate", page="Settings" }); foreach(string other in new[]{ "start","start-own","download","remove","cancel" }) { bool open=true; try { Do(other); } catch(InvalidOperationException) { open=false; } Require(!open,other+" from another page"); } Ask(new { kind="navigate", page="Play" });
                // A run from it, and one from the player's own: named, and never held against each other.
                BenchmarkRun.Result Fly(string action) { now=Do(action); Require(!now.GetProperty("failed").GetBoolean(),action+": "+now.GetProperty("message").GetString()); now=Until(s=>!s.GetProperty("benchmark").GetProperty("active").GetBoolean(),"the end of the run"); var r=now.GetProperty("benchmark").GetProperty("result"); return new BenchmarkRun.Result { save=r.GetProperty("save").GetString(), own=r.GetProperty("own").GetBoolean(), version=JsonDocument.Parse(File.ReadAllText(Path.Combine(given,"results","save.json"))).RootElement.GetProperty("id").GetString() }; }
                var down=Fly("start"); var mine=Fly("start-own"); Require(started==2 && down.save.StartsWith("Gone Fishing, published by PoolBoyVI") && !down.own && mine.save.StartsWith("Night Shift, ") && mine.own && down.version!=mine.version,"the runs name "+down.save+" and "+mine.save); started=0;
                // Held by another program: said as that, and not to be downloaded again.
                string one=BenchmarkSave.At(BenchmarkSave.Place(p.Install),BenchmarkSave.Pin.Files.Last().Name); asked=Asks;
                using(new FileStream(one,FileMode.Open,FileAccess.Read,FileShare.None)) { No(Do("start"),"a start while it is held",BenchmarkSave.Held); Require(State()=="held","held is shown as "+State()); Do("download"); now=Until(s=>Save(s).GetProperty("state").GetString()!="downloading","the end of that"); Require(Save(now).GetProperty("state").GetString()=="held" && Save(now).GetProperty("problem").GetString()==BenchmarkSave.Held && Asks==asked,"it was fetched while it was held"); }
                Require(State()=="ready","after it was let go: "+State());
                // Without the game's own settings: said beforehand, with the download there and without it.
                bool Set()=>Save(Ask(new { kind="poll" })).GetProperty("settings").GetBoolean(); string settings=p.Container("SettingsProfileSettings"), aside=Path.Combine(p.At,"aside"); Require(Set(),"the game's settings are not seen"); Directory.Move(settings,aside); Require(!Set(),"nobody says that they are missing"); No(Do("start"),"a start without them",BenchmarkRun.SettingsFirst); Directory.Move(aside,settings); Require(Set(),"they are not seen again");
                Require(Save(Ask(new { kind="poll" })).GetProperty("kept").ValueKind==JsonValueKind.Null,"something was kept");
                Spoil(p.Install); Require(State()=="none" && Save(Ask(new { kind="poll" })).GetProperty("problem").GetString()==BenchmarkSave.Broken,"a damaged one is not told"); No(Do("start"),"a start from a damaged one",BenchmarkSave.Broken);
                Net(_=>Give(good)); Do("download"); Until(s=>Save(s).GetProperty("state").GetString()=="ready","the new download"); Require(!Do("remove").GetProperty("failed").GetBoolean() && State()=="none","removing it"); No(Do("start"),"a start after removing it",BenchmarkSave.NotYet);
                Require(!Do("start-own").GetProperty("failed").GetBoolean() && started==1,"the player's own save needs a download"); Until(s=>!s.GetProperty("benchmark").GetProperty("active").GetBoolean(),"the end of that run");
                Directory.Delete(Path.Combine(p.Install.Root,"assets"),true); started=0; asked=Asks; No(Do("download"),"a download without the benchmark's files","not in this Liveleek"); Require(Asks==asked,"it asked the network all the same");
            } finally { host.Dispose(); Launcher.BenchmarkProgram=program; }
            // Two results from different saves, made alike in everything else.
            var a=new BenchmarkRun.Result { saveId="a" }; a.zones.Add(AdviceTests.Zone("Downtown",30,0.1,0.2,11000)); var b=new BenchmarkRun.Result { saveId="b", zones=a.zones };
            Require(AdviceCompare.Make(a,b,new List<AdviceCompare.Change>(),false).rows.Count==0 && AdviceCompare.Make(a,b,new List<AdviceCompare.Change>(),false).said.Contains("different saves") && AdviceCompare.Make(a,a,new List<AdviceCompare.Change>(),false).rows.Count>0,"results from different saves are compared");
        }

        static void Alone(string root,Action work) {
            var pin=BenchmarkSave.Pin; var network=BenchmarkSave.Network; var names=SaveSearch.ProcessNames; var young=BenchmarkRun.Young;
            Directory.CreateDirectory(root);
            try {
                SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "explorer" }; BenchmarkRun.Young=TimeSpan.Zero;
                var files=Entries(root); good=Zip(files); BenchmarkSave.Pin=PinOf(good,files); work();
            } finally {
                BenchmarkSave.Pin=pin; BenchmarkSave.Network=network; BenchmarkSave.Step=null; BenchmarkRun.CopyStep=null; SaveSearch.ProcessNames=names; BenchmarkRun.Young=young;
                for(int again=20;Directory.Exists(root);again--) try { Directory.Delete(root,true); } catch(IOException) when(again>0) { Thread.Sleep(50); } catch(UnauthorizedAccessException) when(again>0) { Thread.Sleep(50); }
            }
        }
        internal static void Run(string scratch) {
            string root=Path.Combine(scratch,"benchmark-save-"+Guid.NewGuid().ToString("N"));
            Alone(root,()=>{ foreach(var one in Cases) { string at=Path.Combine(root,one.Name); Directory.CreateDirectory(at); one.Run(at); } });
        }
        /// The real file from GitHub into a scratch folder: one download, and a run's copy made of it.
        internal static void Real(string report) {
            string root=Path.Combine(Path.GetTempPath(),"liveleek-bench-save-"+Guid.NewGuid().ToString("N")); Directory.CreateDirectory(root);
            try {
                var p=new BenchmarkTests.Place(root,"p"); var watch=Stopwatch.StartNew(); int last=0; BenchmarkSave.Fetch(p.Install,n=>last=n,CancellationToken.None); double took=watch.Elapsed.TotalSeconds;
                Require(BenchmarkSave.Pin==BenchmarkSave.Rbench && Ready(p.Install) && Clean(p.Install) && last==BenchmarkSave.Rbench.Bytes,"the real download");
                var run=BenchmarkRun.Prepare(p.Install,p.Profile,SaveSearch.Title,false); string said; try { said=String.Join(Environment.NewLine,BenchmarkRun.Listing(run.Title).Select(f=>f.Value.Item1.ToString().PadLeft(8)+"  "+f.Key)); } finally { run.Forget(); }
                BenchmarkSave.Remove(p.Install); Require(BenchmarkSave.Look(p.Install)==BenchmarkSave.State.None && Clean(p.Install),"removing it");
                File.WriteAllText(report,"PASS: the real file, "+last+" bytes in "+took.ToString("0.0",System.Globalization.CultureInfo.InvariantCulture)+" s, checked, stored, copied for a run and removed."+Environment.NewLine+"Save: "+run.Save+Environment.NewLine+"Id: "+run.SaveId+Environment.NewLine+said+Environment.NewLine);
            } finally { Directory.Delete(root,true); }
        }
        /// For the preview pictures: a download that failed, one under way, and one that is there. The
        /// made-up save stays in use until the program ends.
        internal static void Shown(Install install,Func<object,JsonElement> ask,Action<string,JsonElement,string> write) {
            var files=Entries(Path.GetDirectoryName(install.Root)); good=Zip(files); BenchmarkSave.Pin=PinOf(good,files);
            JsonElement Until(Func<JsonElement,bool> seen) { for(int i=0;i<1000;i++) { Application.DoEvents(); var now=ask(new { kind="poll" }); if(seen(now.GetProperty("benchmark").GetProperty("save"))) return now; Thread.Sleep(10); } throw new Exception("The preview's download did not come to its end."); }
            Net(_=>throw new HttpRequestException("none")); ask(new { kind="benchmark", action="download" }); write("play-benchmark-get-failed",Until(s=>s.GetProperty("state").GetString()=="none"),null);
            using(var go=new ManualResetEvent(false)) {
                Net(_=>Give(new Slow(good,good.Length*43/100+1,go))); ask(new { kind="benchmark", action="download" }); write("play-benchmark-getting",Until(s=>s.GetProperty("percent").GetInt32()>=43),null);
                go.Set(); Until(s=>s.GetProperty("state").GetString()=="ready");
            }
        }
    }
}
