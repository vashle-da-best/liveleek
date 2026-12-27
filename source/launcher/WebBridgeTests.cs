using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Threading;
using System.Windows.Forms;

namespace Liveleek {
    // Inert test: exercises the C# browser contract without starting Photino or LARP.
    internal static class WebBridgeTests {
        static IEnumerable<JsonElement> Nodes(JsonElement root) {
            if(root.ValueKind!=JsonValueKind.Object) yield break;
            if(root.TryGetProperty("type",out _)) yield return root;
            if(root.TryGetProperty("children",out var children))
                foreach(var c in children.EnumerateArray()) foreach(var n in Nodes(c)) yield return n;
            if(root.TryGetProperty("rows",out var rows))
                foreach(var row in rows.EnumerateArray()) foreach(var cell in row.EnumerateArray())
                    foreach(var n in Nodes(cell.GetProperty("node"))) yield return n;
        }
        static void Require(bool condition,string message) { if(!condition) throw new Exception(message); }
        internal static void Run(string report) {
            string root=Path.Combine(Path.GetTempPath(),"liveleek-bridge-test-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(root);
            // No test looks at the programs of this PC: a game may be running on it.
            var programs=SaveSearch.ProcessNames;
            SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "explorer" };
            // Nor at its event log, its clipboard and its browser.
            Launcher.CrashEvents=_=>null; Launcher.CrashPatience=TimeSpan.Zero; Launcher.CrashClipboard=_=>{ }; Launcher.ModsFile=(owner,name)=>null; Launcher.CrashOpen=_=>throw new InvalidOperationException("A test opened something.");
            try {
                NewsTests.Rules();
                ModTests.Run(root);
                SaveTests.Window(root);
                CrashTests.Window(root);
                PreReleaseTests.Windows(root);
                BenchmarkTests.Run(root);
                BenchmarkSaveTests.Run(root);
                AdviceTests.Window(root);
                string fallback=FallbackTests.Window(root);
                var install=new Install(root);
                // A list of its own, just read: the page asks no server for one.
                Install.Write(Path.Combine(root,"mods","catalog","mods.json"),"{\"mods\":[{\"id\":\"a-mod\",\"name\":\"<b>A mod</b>\",\"repo\":\"a/b\",\"category\":\"fun\"}]}");
                var pushed=new List<string>();
                // Marked as brought up to date, as Install.Read marks every profile: an unmarked one gets the added defaults back at each read.
                using(var host=new Launcher(install,new Profile { DefaultsAdded=Profile.CleanedSet },"Test",true)) {
                    JsonElement Dispatch(object request)=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                    JsonElement Navigate(string page)=>Dispatch(new {kind="navigate",page});
                    string Kind(JsonElement n)=>n.GetProperty("type").GetString();
                    string Name(JsonElement n)=>n.TryGetProperty("name",out var name) && name.ValueKind==JsonValueKind.String ? name.GetString() : null;
                    JsonElement Tab(string name) {
                        var now=Dispatch(new {kind="poll"});
                        var button=Nodes(now.GetProperty("tree")).Single(n=>Kind(n)=="button" && n.GetProperty("text").GetString()==name);
                        return Dispatch(new {kind="click",id=button.GetProperty("id").GetInt32()});
                    }
                    // 1.3.58: a first start (no profile yet) is offered the tour, once.
                    host.StartWeb(UiState.Load(install),true,pushed.Add);
                    var home=Dispatch(new {kind="ready"});
                    Require(home.GetProperty("ready").GetBoolean()==false,"An empty installation was marked ready.");
                    Require(home.GetProperty("tour").GetProperty("due").GetBoolean() && home.GetProperty("tour").GetProperty("first").GetBoolean() && home.GetProperty("saves").ValueKind==JsonValueKind.Null,
                        "A first start is not offered the tour.");
                    // 1.3.59: a poll that finds nothing new is answered with a word, everything else in full.
                    string Answer(object request)=>host.WebAnswer(JsonSerializer.SerializeToElement(request));
                    const string Same="{\"kind\":\"same\"}";
                    Answer(new {kind="poll"});
                    Require(Answer(new {kind="poll"})==Same,"An unchanged page was sent again.");
                    Require(Answer(new {kind="ready"}).StartsWith("{\"kind\":\"state\"") && Answer(new {kind="poll"})==Same,"A page that starts anew was not told its state.");
                    string turned=Answer(new {kind="navigate",page="Settings"});
                    Require(turned.StartsWith("{\"kind\":\"state\"") && turned.Contains("\"page\":\"Settings\"") && Answer(new {kind="poll"})==Same,"A change of page was not told, or told twice.");
                    Dispatch(new {kind="navigate",page="Play"});
                    Require(Answer(new {kind="poll"}).Contains("\"page\":\"Play\"") && Answer(new {kind="poll"})==Same,"A poll kept a change to itself.");
                    host.WebPushed();
                    Require(Answer(new {kind="poll"}).StartsWith("{\"kind\":\"state\""),"A state the page may have left was not told again.");
                    var toured=Dispatch(new {kind="tour"});
                    Require(!toured.GetProperty("tour").GetProperty("due").GetBoolean() && !UiState.Load(install).TourDue && File.Exists(UiState.FileFor(install)) && !File.Exists(install.Saved),
                        "The tour is offered again after it was finished or skipped, or remembering it wrote the profile.");
                    home=Dispatch(new {kind="console",value="Xbox Series S"});
                    Require(install.Read().Console=="series-s","Play console did not save.");
                    var settings=Navigate("Settings");
                    var controls=Nodes(settings.GetProperty("tree")).ToList();
                    var console=controls.Single(n=>n.GetProperty("type").GetString()=="select" &&
                        n.GetProperty("options").EnumerateArray().Any(o=>o.GetString()=="Xbox Series X"));
                    var id=console.GetProperty("id").GetInt32();
                    Dispatch(new {kind="set",id,value=0});
                    Require(install.Read().Console=="series-x","Settings console did not reach the original save handler.");
                    foreach(string tab in new[]{"Display","Performance","Game","Advanced","Controls","Launch"}) {
                        settings=Dispatch(new {kind="poll"});
                        var button=Nodes(settings.GetProperty("tree")).Single(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString()==tab);
                        settings=Dispatch(new {kind="click",id=button.GetProperty("id").GetInt32()});
                        Require(Nodes(settings.GetProperty("tree")).Any(n=>n.GetProperty("type").GetString()=="button" &&
                            n.GetProperty("text").GetString()==tab && n.GetProperty("selected").GetBoolean()),"Failed settings tab: "+tab);
                    }
                    // 1.3.58: every Settings switch has its row, with its sentence, on its tab.
                    foreach(string tab in new[]{"Display","Performance","Controls"}) {
                        var tree=Tab(tab).GetProperty("tree");
                        var named=Nodes(tree).Select(Name).Where(n=>n!=null).ToList();
                        var hints=Nodes(tree).Where(n=>Kind(n)=="label" && n.TryGetProperty("hint",out var h) && h.ValueKind==JsonValueKind.String).Select(n=>n.GetProperty("text").GetString()).ToList();
                        foreach(var quick in Quick.All.Where(q=>q.Tab==tab))
                            Require(named.Contains(quick.Label) && hints.Contains(quick.Label),"The "+tab+" tab has no row for "+quick.Key+".");
                    }
                    // Asked twice, a page that did not change is the same to the letter, numbers of its
                    // parts included: the web page draws it anew whenever it is not.
                    foreach(string page in new[]{"Play","Setup","Files","Activity","Updates","Settings"}) {
                        Navigate(page);
                        string first=Dispatch(new {kind="poll"}).GetProperty("tree").GetRawText();
                        Require(first==Dispatch(new {kind="poll"}).GetProperty("tree").GetRawText(),"The "+page+" page is another one at every poll.");
                    }
                    // A variable set on Advanced shows on its switch, and the switch writes the variable.
                    var list=Nodes(Tab("Advanced").GetProperty("tree")).Single(n=>Kind(n)=="catalog");
                    Require(list.GetProperty("data").GetProperty("mode").GetString()=="advanced","The Advanced tab is not the list of variables.");
                    var rows=Dispatch(new {kind="catalog",mode="advanced"});
                    // Every variable a new profile starts with has a row of its own in the catalog.
                    Require(rows.GetProperty("kind").GetString()=="catalog" && rows.GetProperty("rows").GetArrayLength()==install.EnvFields.Count &&
                        !rows.GetProperty("rows").EnumerateArray().Any(r=>r.GetProperty("group").GetString().StartsWith("In your profile")) &&
                        rows.GetProperty("defaults").GetProperty("LARP_INFLATE").GetString()=="fast" &&
                        rows.GetProperty("rows").EnumerateArray().Count(r=>r.GetProperty("quick").ValueKind==JsonValueKind.String)==Quick.All.Length,"The list of variables is not complete.");
                    Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_ANISO",value=" 16 "});
                    Require(install.Read().Advanced["LARP_ANISO"]=="16","An Advanced variable did not save.");
                    var filtering=Nodes(Tab("Display").GetProperty("tree")).Single(n=>Kind(n)=="select" && Name(n)=="Texture filtering");
                    Require(filtering.GetProperty("selected").GetInt32()==4,"A variable set on Advanced is not shown by its Settings choice.");
                    Dispatch(new {kind="set",id=filtering.GetProperty("id").GetInt32(),value=0});
                    Require(install.Read().Advanced["LARP_ANISO"]=="0","The game's own texture filtering did not write LARP_ANISO=0.");
                    Dispatch(new {kind="set",id=filtering.GetProperty("id").GetInt32(),value=4});
                    Require(!install.Read().Advanced.ContainsKey("LARP_ANISO"),"Choosing the runtime's default on Settings left the variable set.");
                    var hdr=Nodes(Dispatch(new {kind="poll"}).GetProperty("tree")).Single(n=>Kind(n)=="check" && Name(n)=="HDR output");
                    Require(!hdr.GetProperty("value").GetBoolean(),"HDR starts switched on.");
                    Dispatch(new {kind="set",id=hdr.GetProperty("id").GetInt32(),value=true});
                    Require(install.Read().Advanced["LARP_HDR"]=="1","The HDR switch did not write LARP_HDR=1.");
                    Dispatch(new {kind="set",id=hdr.GetProperty("id").GetInt32(),value=false});
                    Require(!install.Read().Advanced.ContainsKey("LARP_HDR"),"Switching HDR off left LARP_HDR set.");
                    // Windows sets the variable too: back at the default the row shows what the game gets, and by whom.
                    try {
                        Environment.SetEnvironmentVariable("LARP_HDR","1"); Environment.SetEnvironmentVariable("LARP_INPUT_POLL_MS","7");
                        Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_HDR",value="0"}); Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_INPUT_POLL_MS",value="4"});
                        JsonElement Row(string tab,string name)=>Nodes(Tab(tab).GetProperty("tree")).Single(n=>Name(n)==name && Kind(n)!="label");
                        JsonElement After(int id,object value)=>Dispatch(new {kind="set",id,value}).GetProperty("tree");
                        int row=Row("Display","HDR output").GetProperty("id").GetInt32(); After(row,true); var tree=After(row,false);
                        var now=Nodes(tree).Single(n=>Name(n)=="HDR output" && Kind(n)=="check");
                        Require(!install.Read().Advanced.ContainsKey("LARP_HDR") && now.GetProperty("value").GetBoolean() && !now.GetProperty("enabled").GetBoolean() &&
                            Nodes(tree).Any(n=>n.TryGetProperty("hint",out var h) && h.ValueKind==JsonValueKind.String && h.GetString().Contains("Windows sets LARP_HDR to 1")),"A switch shows the default although Windows decides the variable.");
                        var poller=Row("Performance","Controller and key polling"); var names=poller.GetProperty("options").EnumerateArray().Select(o=>o.GetString()).ToList();
                        now=Nodes(After(poller.GetProperty("id").GetInt32(),names.IndexOf("Every 2 ms"))).Single(n=>Name(n)=="Controller and key polling" && Kind(n)=="select");
                        Require(!install.Read().Advanced.ContainsKey("LARP_INPUT_POLL_MS") && now.GetProperty("text").GetString()=="Custom: 7" && !now.GetProperty("enabled").GetBoolean(),"A choice shows the default although Windows decides the variable.");
                    } finally { Environment.SetEnvironmentVariable("LARP_HDR",null); Environment.SetEnvironmentVariable("LARP_INPUT_POLL_MS",null); }
                    // The controls file: the page is told while its text differs from what is saved.
                    JsonElement Text()=>Nodes(Dispatch(new {kind="poll"}).GetProperty("tree")).Single(n=>Kind(n)=="textarea");
                    void Press(string name)=>Dispatch(new {kind="click",id=Nodes(Dispatch(new {kind="poll"}).GetProperty("tree")).Single(n=>Kind(n)=="button" && n.GetProperty("text").GetString()==name).GetProperty("id").GetInt32()});
                    Tab("Controls"); Require(!Text().GetProperty("unsaved").GetBoolean(),"The controls file counts as unsaved at once.");
                    Dispatch(new {kind="set",id=Text().GetProperty("id").GetInt32(),value="[mouse]\nmine=1"}); Require(Text().GetProperty("unsaved").GetBoolean() && !File.Exists(install.ControlFile(install.Read())),"Typed controls do not count as unsaved.");
                    Press("Save controls"); Require(!Text().GetProperty("unsaved").GetBoolean() && File.ReadAllText(install.ControlFile(install.Read())).Contains("mine=1"),"Saved controls still count as unsaved.");
                    Press("Load template"); Require(Text().GetProperty("unsaved").GetBoolean(),"A loaded template does not count as unsaved.");
                    File.Delete(install.ControlFile(install.Read())); Tab("Display");
                    // A switch that is on by default writes the variable only to turn it off.
                    var gradient=Nodes(Dispatch(new {kind="poll"}).GetProperty("tree")).Single(n=>Kind(n)=="check" && Name(n)=="Screen gradient");
                    Require(gradient.GetProperty("value").GetBoolean(),"The screen gradient does not start on.");
                    Dispatch(new {kind="set",id=gradient.GetProperty("id").GetInt32(),value=false});
                    Require(install.Read().Advanced["LARP_NO_SCREEN_GRADIENT"]=="1","Switching the screen gradient off did not write LARP_NO_SCREEN_GRADIENT=1.");
                    // A value no choice stands for is shown, and can be chosen again after another one.
                    Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_INPUT_POLL_MS",value="3"});
                    var polling=Nodes(Tab("Performance").GetProperty("tree")).Single(n=>Kind(n)=="select" && Name(n)=="Controller and key polling");
                    int own=polling.GetProperty("options").EnumerateArray().Select(o=>o.GetString()).ToList().IndexOf("Custom: 3"), polls=polling.GetProperty("id").GetInt32();
                    Require(own>=0 && polling.GetProperty("selected").GetInt32()==own,"A value typed on Advanced is not shown on its choice.");
                    Dispatch(new {kind="set",id=polls,value=own==0 ? 1 : 0}); Require(!install.Read().Advanced.TryGetValue("LARP_INPUT_POLL_MS",out var other) || other!="3","Another choice did not replace a typed value.");
                    Dispatch(new {kind="set",id=polls,value=own}); Require(install.Read().Advanced["LARP_INPUT_POLL_MS"]=="3","A typed value cannot be chosen again.");
                    Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_INPUT_POLL_MS",value=""});
                    // The driver's shader work: a "0" from Advanced is shown and stays until another is chosen.
                    Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_D3D12_BACKGROUND",value="0"});
                    JsonElement Driver()=>Nodes(Tab("Performance").GetProperty("tree")).Single(n=>(Kind(n)=="select" || Kind(n)=="check") && Name(n)=="Keep driver shader work out of the way");
                    var driver=Driver(); Tab("Display"); driver=Driver();
                    Require(Kind(driver)=="select" && driver.GetProperty("text").GetString()=="Custom: 0" && install.Read().Advanced["LARP_D3D12_BACKGROUND"]=="0","Opening the page changed or hid LARP_D3D12_BACKGROUND=0.");
                    Dispatch(new {kind="set",id=driver.GetProperty("id").GetInt32(),value=driver.GetProperty("options").EnumerateArray().Select(o=>o.GetString()).ToList().IndexOf("On")});
                    driver=Driver(); Require(Kind(driver)=="check" && driver.GetProperty("value").GetBoolean() && !install.Read().Advanced.ContainsKey("LARP_D3D12_BACKGROUND"),"On is not the runtime's default for the driver's shader work.");
                    Dispatch(new {kind="set",id=driver.GetProperty("id").GetInt32(),value=false}); Require(install.Read().Advanced["LARP_D3D12_BACKGROUND"]=="1","Off did not leave the driver's shader work free.");
                    Dispatch(new {kind="set",id=driver.GetProperty("id").GetInt32(),value=true}); Require(!install.Read().Advanced.ContainsKey("LARP_D3D12_BACKGROUND"),"On again left the variable set.");
                    // "As chosen in the F10 menu" writes nothing; "Automatic" is a choice of its own.
                    foreach(string row in new[]{"Input|LARP_CONTROLS","Button prompts|LARP_PROMPTS"}) {
                        string label=row.Split('|')[0], key=row.Split('|')[1];
                        var choice=Nodes(Tab("Controls").GetProperty("tree")).Single(n=>Kind(n)=="select" && Name(n)==label);
                        var words=choice.GetProperty("options").EnumerateArray().Select(o=>o.GetString()).ToList(); int box=choice.GetProperty("id").GetInt32();
                        Require(words[choice.GetProperty("selected").GetInt32()]=="As chosen in the F10 menu","The "+label+" row does not say that the F10 menu decides.");
                        Dispatch(new {kind="set",id=box,value=words.IndexOf("Automatic")}); Require(install.Read().Advanced[key]=="auto","Automatic did not write "+key+"=auto.");
                        Dispatch(new {kind="set",id=box,value=words.IndexOf("As chosen in the F10 menu")}); Require(!install.Read().Advanced.ContainsKey(key),"Leaving "+key+" to the F10 menu kept the variable.");
                    }
                    // A word typed on Advanced is stored as the runtime spells it.
                    Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_NO_VIGNETTE",value=" TINT "}); Require(install.Read().Advanced["LARP_NO_VIGNETTE"]=="tint","A word typed in capitals was stored as it was typed.");
                    // The list: back to Liveleek's own value, cleared, refused, and all reset.
                    Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_INFLATE",value="old"});
                    Require(install.Read().Advanced["LARP_INFLATE"]=="old","A default variable did not change.");
                    Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_INFLATE"});
                    Require(install.Read().Advanced["LARP_INFLATE"]=="fast","Reset did not put Liveleek's own value back.");
                    Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_INFLATE",value=""});
                    Require(!install.Read().Advanced.ContainsKey("LARP_INFLATE"),"A blank value did not clear the variable.");
                    string managed=install.EnvFields.First(f=>install.Managed(f.Key)).Key;
                    var refusedSet=Dispatch(new {kind="catalog-set",mode="advanced",key=managed,value="1"});
                    Require(refusedSet.GetProperty("failed").GetBoolean() && !install.Read().Advanced.ContainsKey(managed) && !Dispatch(new {kind="poll"}).GetProperty("failed").GetBoolean(),
                        "A variable a launch setting decides was changed, or the refusal is not said once.");
                    bool unknownKey=false;
                    try { Dispatch(new {kind="catalog-set",mode="advanced",key="LARP_NOT_A_VARIABLE",value="1"}); } catch(ArgumentException) { unknownKey=true; }
                    Require(unknownKey,"A variable that is not in the catalog was accepted.");
                    // Reset all keeps the player's name and the switch beside it: they are launch settings.
                    Dispatch(new {kind="catalog-set",mode="advanced",key=Launcher.NameKey,value=" Lucia "}); var switchRow=Nodes(Tab("Launch").GetProperty("tree")).Single(n=>Kind(n)=="check" && Name(n)=="Use the name in multiplayer mods");
                    Dispatch(new {kind="set",id=switchRow.GetProperty("id").GetInt32(),value=false}); Dispatch(new {kind="catalog-reset"});
                    Require(install.Read().Advanced[Launcher.NameKey]=="Lucia" && !install.Read().NameInMods && !install.Read().Advanced.ContainsKey("LARP_NO_VIGNETTE"),"Reset all took the player's name, or left a variable set.");
                    Require(Dispatch(new {kind="catalog-set",mode="advanced",key=Launcher.NameKey,value="9 lives"}).GetProperty("failed").GetBoolean() && install.Read().Advanced[Launcher.NameKey]=="Lucia","A name the game refuses was saved from Advanced.");
                    Dispatch(new {kind="set",id=Nodes(Tab("Launch").GetProperty("tree")).Single(n=>Kind(n)=="check" && Name(n)=="Use the name in multiplayer mods").GetProperty("id").GetInt32(),value=true});
                    Dispatch(new {kind="catalog-set",mode="advanced",key=Launcher.NameKey,value=""}); Dispatch(new {kind="catalog-reset"});
                    var fresh=new Profile().Advanced;
                    var after=install.Read().Advanced;
                    Require(after.Count==fresh.Count && fresh.All(p=>after.TryGetValue(p.Key,out var v) && v==p.Value),"Reset all did not put the starting variables back.");
                    // The Game tab without a game folder: listed, and saving is refused in words.
                    Require(Nodes(Tab("Game").GetProperty("tree")).Single(n=>Kind(n)=="catalog").GetProperty("data").GetProperty("note").GetString().Contains("game folder"),"The Game tab does not ask for the game folder.");
                    var option=install.GameFields.First(f=>!install.Managed(f.Env) && f.Choices.Length>0);
                    Require(Dispatch(new {kind="catalog-set",mode="game",key=option.Key,value=option.Choices[0].Trim()}).GetProperty("failed").GetBoolean(),"A game setting was saved without a game folder.");
                    // The player's name.
                    var player=Nodes(Tab("Launch").GetProperty("tree")).Single(n=>Kind(n)=="text" && Name(n)=="Player name");
                    int playerId=player.GetProperty("id").GetInt32();
                    Dispatch(new {kind="set",id=playerId,value="  Vice City 86 "});
                    Require(install.Read().Advanced[Launcher.NameKey]=="Vice City 86","The player name did not save.");
                    Require(Dispatch(new {kind="set",id=playerId,value="9 lives; rm"}).GetProperty("failed").GetBoolean() && install.Read().Advanced[Launcher.NameKey]=="Vice City 86","A player name the game could not show was saved.");
                    // What is wrong with a name is said under its field, until a good one is typed.
                    string Wrong()=>Nodes(Dispatch(new {kind="poll"}).GetProperty("tree")).Single(n=>Kind(n)=="text" && Name(n)=="Player name").TryGetProperty("problem",out var w) && w.ValueKind==JsonValueKind.String ? w.GetString() : null;
                    Require(Wrong()!=null && Wrong().StartsWith("Not saved."),"A refused name is not marked at its field."); Dispatch(new {kind="set",id=playerId,value="Lou"}); Require(Wrong()==null,"A good name still counts as refused.");
                    Dispatch(new {kind="set",id=playerId,value=""});
                    Require(!install.Read().Advanced.ContainsKey(Launcher.NameKey),"An empty player name left the variable set.");
                    // Other builds' saves, in a made-up PC: found in the background, shown, copied in, used in place.
                    string pc=Path.Combine(root,"pc"), drive=Path.Combine(pc,"drive"), local=Path.Combine(pc,"AppData","Local");
                    var day=new DateTime(2026,12,20,18,30,0,DateTimeKind.Utc);
                    string ownData=install.Full("data");
                    SaveSamples.Build(ownData,SaveSearch.Title,day.AddDays(-30),("First Light",4.0));
                    SaveSamples.Build(Path.Combine(local,"victory","data"),SaveSearch.Title,day,("Harbour Run",52.47),("Night Shift",37.62));
                    string vodka=Path.Combine(drive,"Games","Vodka");
                    SaveSamples.Build(Path.Combine(vodka,"data"),SaveSearch.Title,day.AddDays(-2),("Night Shift",41.0));
                    File.WriteAllText(Path.Combine(vodka,"vodka.exe"),"inert test file");
                    host.SavesRoots=new[]{drive}; host.SavesAppData=new[]{local,Path.Combine(pc,"AppData","Roaming"),Path.Combine(pc,"AppData","LocalLow")};
                    Navigate("Files");
                    pushed.Clear();
                    var opening=Dispatch(new {kind="saves",action="open"}).GetProperty("saves");
                    Require(opening.GetProperty("open").GetBoolean() && opening.GetProperty("searching").GetBoolean(),"Opening the saves window does not start the search.");
                    JsonElement Searched() {
                        var until=DateTime.UtcNow.AddSeconds(30);
                        while(DateTime.UtcNow<until) {
                            Application.DoEvents();
                            var now=Dispatch(new {kind="poll"}).GetProperty("saves");
                            if(!now.GetProperty("searching").GetBoolean()) return now;
                            Thread.Sleep(15);
                        }
                        throw new Exception("The search for saves did not finish.");
                    }
                    var foundSaves=Searched();
                    var sets=foundSaves.GetProperty("sets").EnumerateArray().ToList();
                    Require(pushed.Count>0 && pushed.All(p=>p.Contains("\"kind\":\"push\"")),"The search did not tell the page when it was done.");
                    Require(sets.Count==3 && sets[0].GetProperty("own").GetBoolean() && sets[1].GetProperty("build").GetString().StartsWith("VIctory") &&
                        sets[1].GetProperty("best").GetDouble()==52.5 && sets[1].GetProperty("inPlace").GetBoolean() && sets[2].GetProperty("build").GetString()=="Vodka",
                        "The saves window does not list the builds found, newest first after Liveleek's own.");
                    var top=sets[1].GetProperty("slots")[0];
                    Require(top.GetProperty("name").GetString()=="Autosave" && top.GetProperty("label").GetString()=="Harbour Run" && top.GetProperty("story").GetDouble()==52.5 &&
                        top.GetProperty("newest").GetBoolean() && top.GetProperty("saved").GetString().StartsWith("2026-12-20T18:30:00") &&
                        sets[1].GetProperty("slots")[1].GetProperty("name").GetString()=="Slot 1","A save's line (slot, mission, progress, date) is wrong.");
                    Require(Dispatch(new {kind="saves",action="copy",id=sets[0].GetProperty("id").GetString()}).GetProperty("failed").GetBoolean(),"Liveleek's own saves were copied onto themselves.");
                    Require(Dispatch(new {kind="saves",action="copy",id="no-such-set"}).GetProperty("failed").GetBoolean(),"A set that is not listed was copied.");
                    var copied=Dispatch(new {kind="saves",action="copy",id=sets[2].GetProperty("id").GetString()});
                    Require(!copied.GetProperty("failed").GetBoolean() && copied.GetProperty("saves").GetProperty("done").GetString().StartsWith("Copied "),"Copying a set in failed: "+copied.GetProperty("message").GetString());
                    var mine=SaveSearch.ReadSlots(Path.Combine(ownData,SaveSearch.Title));
                    Require(mine.Count==1 && mine[0].Label=="Night Shift" && mine[0].Story==41.0 && Directory.EnumerateDirectories(Path.Combine(ownData,SaveSearch.Title),"saves-backup-*").Count()==1 &&
                        File.Exists(Path.Combine(vodka,"data",SaveSearch.Title,"storage","profile.bin")),"The copy is not what Liveleek reads now, the earlier saves were not kept, or the source changed.");
                    Searched();
                    var used=Dispatch(new {kind="saves",action="use",id=sets[1].GetProperty("id").GetString()});
                    Require(!used.GetProperty("failed").GetBoolean() && String.Equals(install.Data(install.Read()),Path.Combine(local,"victory","data"),StringComparison.OrdinalIgnoreCase),
                        "Using a folder in place did not point Liveleek's data at it.");
                    var shared=Searched();
                    Require(shared.GetProperty("elsewhere").GetBoolean() && shared.GetProperty("sets")[0].GetProperty("own").GetBoolean() &&
                        shared.GetProperty("sets")[0].GetProperty("folder").GetString().StartsWith(Path.Combine(local,"victory"),StringComparison.OrdinalIgnoreCase),"The folder in use is not shown as the one in use.");
                    Dispatch(new {kind="saves",action="own"});
                    Require(install.Read().Data=="data","Going back to Liveleek's own folder did not save.");
                    Searched();
                    Require(Dispatch(new {kind="saves",action="close"}).GetProperty("saves").GetProperty("open").GetBoolean()==false,"The saves window did not close.");
                    Navigate("Settings");
                    foreach(string page in new[]{"Setup","Files","Activity","Updates"}) {
                        var result=Navigate(page);
                        Require(Nodes(result.GetProperty("tree")).Any(n=>n.GetProperty("type").GetString()=="button"),"Empty page: "+page);
                    }
                    var modsPage=Navigate("Mods").GetProperty("mods");
                    Require(modsPage.GetProperty("enabled").GetBoolean() && modsPage.GetProperty("profile").ValueKind==JsonValueKind.Null && modsPage.GetProperty("cards").GetArrayLength()==3,"The Mods page is wrong for a fresh install.");
                    modsPage=Dispatch(new {kind="mods",action="look",text="A MOD",category="fun",sort="name",all=true,limit=24}).GetProperty("mods");
                    Require(modsPage.GetProperty("cards").GetArrayLength()==1 && modsPage.GetProperty("cards")[0].GetProperty("id").GetString()=="a-mod","The mod search is wrong.");
                    modsPage=Dispatch(new {kind="mods",action="profile-new",name="Night drive"}).GetProperty("mods");
                    Require(install.Read().ModProfile=="night-drive" && modsPage.GetProperty("profiles")[0].GetProperty("name").GetString()=="Night drive","A new mod profile was not chosen and saved.");
                    Dispatch(new {kind="mods",action="switch",value=false});
                    Require(!install.Read().ModsEnabled,"The Mods switch did not save.");
                    // Verify Hardware Wizard tab navigation & preset recommendations across GPU tiers.
                    var setupPage=Navigate("Setup");
                    var setupNodes=Nodes(setupPage.GetProperty("tree")).ToList();
                    Require(setupNodes.Any(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString()=="Hardware Wizard"),"Hardware Wizard tab missing on Setup.");
                    Require(setupNodes.Any(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString()=="Manual & Tools"),"Manual & Tools tab missing on Setup.");
                    var nextBtn=setupNodes.Single(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString().StartsWith("Next: Target FPS"));
                    setupPage=Dispatch(new {kind="click",id=nextBtn.GetProperty("id").GetInt32()});
                    Require(Nodes(setupPage.GetProperty("tree")).Any(n=>n.GetProperty("type").GetString()=="select" && n.GetProperty("name").GetString()=="Target base framerate preset"),"Wizard step 2 preset selector missing.");

                    // Pure HardwareAdvisor tier matrix checks (no live hardware dependency).
                    var rtx5070=LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce RTX 5070",12288,true,12288,"AMD Ryzen 7 5800X3D",16,64,3440,1440,170,true);
                    var rec5070=LiveleekHardware.HardwareAdvisor.Recommend(rtx5070);
                    Require(rtx5070.SupportsHardwareOmm && rtx5070.SupportsDlssMfg && !rtx5070.IsLegacyWarningGpu,"RTX 5070 capability flags wrong.");
                    Require(rec5070.Presets.Any(p=>p.TargetBaseFps==60) && rec5070.Presets.Any(p=>p.TargetBaseFps==30),"RTX 5070 should offer both 60 FPS and 30 FPS presets.");
                    Require(rec5070.Presets.First(p=>p.RayTracing).Advanced.TryGetValue("LARP_RT_OMM_REPLACE",out var omm5070) && omm5070=="1","RTX 5070 RT preset should enable Hardware OMM.");
                    Require(rec5070.FrameGenChoices.Any(f=>f.FrameGen=="4x" && f.Generator=="dlss"),"RTX 5070 should offer DLSS MFG 4x.");

                    var rtx4090=LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce RTX 4090",24576,true,24576,"AMD Ryzen 7 9800X3D",16,64,2560,1440,165,true);
                    var rec4090=LiveleekHardware.HardwareAdvisor.Recommend(rtx4090);
                    Require(rec4090.CanHit60Base && rec4090.Presets.Any(p=>p.TargetBaseFps==60 && p.RayTracing) && rec4090.Presets.Any(p=>p.TargetBaseFps==30),"RTX 4090 should offer 60 FPS RT-On and 30 FPS Quality presets.");

                    var rtx2060=LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce RTX 2060",6144,false,256,"Intel Core i5-10400",12,16,1920,1080,144,false);
                    var rec2060=LiveleekHardware.HardwareAdvisor.Recommend(rtx2060);
                    Require(!rtx2060.IsLegacyWarningGpu && !rtx2060.SupportsHardwareOmm && rec2060.Presets.Any(p=>p.TargetBaseFps==30),"RTX 2060 should be modern 20-series without OMM.");
                    Require(!rec2060.Presets[0].Advanced.ContainsKey("LARP_RT_OMM_REPLACE"),"RTX 2060 must not enable Hardware OMM.");

                    var gtx1080=LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce GTX 1080 Ti",11264,false,256,"Intel Core i7-7700K",8,16,1920,1080,60,false);
                    var rec1080=LiveleekHardware.HardwareAdvisor.Recommend(gtx1080);
                    Require(gtx1080.IsLegacyWarningGpu && gtx1080.WarningMessage.Contains("GTX 10-series"),"GTX 1080 Ti must show legacy warning.");
                    Require(!rec1080.Presets[0].RayTracing && rec1080.Presets[0].Advanced["LARP_ALLOW_NO_RT"]=="1" && rec1080.Presets[0].Upscaler=="fsr","GTX 1080 Ti preset must disable RT and use FSR.");

                    var rx7900=LiveleekHardware.HardwareAdvisor.Classify("AMD Radeon RX 7900 XTX",24576,true,0,"AMD Ryzen 7 7800X3D",16,32,2560,1440,144,true);
                    var rec7900=LiveleekHardware.HardwareAdvisor.Recommend(rx7900);
                    Require(rec7900.Presets[0].Upscaler=="fsr" && !rec7900.Presets[0].Advanced.ContainsKey("LARP_RT_OMM_REPLACE"),"AMD RX 7900 XTX must use FSR and omit NVIDIA OMM.");

                    // Round-trip installer JSON serialization -> Launcher JsonCodec Profile deserialization.
                    var sampleSel=new LiveleekHardware.WizardSelection { Preset=rec5070.Presets[0], FrameGen=rec5070.FrameGenChoices.First(f=>f.Recommended), EnableRayReconstruction=true, RefreshHz="170", MaxFpsLimit="Off" };
                    string sampleJson=LiveleekHardware.HardwareAdvisor.SerializeProfileJson(sampleSel,rtx5070,@"F:\GTA 6");
                    var parsedProfile=new JsonCodec().Deserialize<Profile>(sampleJson);
                    Require(parsedProfile!=null && parsedProfile.Game==@"F:\GTA 6" && parsedProfile.Upscaler=="dlss" && parsedProfile.Advanced["LARP_SHADER_D2"]=="1","Wizard profile JSON round-trip failed.");

                    // A game folder chosen: the Game tab saves into the title's settings file, and a
                    // start after the first is not called a first start.
                    var withGame=new Profile { Game="Game Folder" };
                    Directory.CreateDirectory(Path.GetDirectoryName(install.GameExe(withGame)));
                    File.WriteAllText(install.GameExe(withGame),"inert test title");
                    using(var second=new Launcher(install,withGame,"Test",true)) {
                        JsonElement Ask(object request)=>JsonSerializer.SerializeToElement(second.WebDispatch(JsonSerializer.SerializeToElement(request)));
                        second.StartWeb(UiState.Load(install),false,pushed.Add);
                        var again=Ask(new {kind="ready"}).GetProperty("tour");
                        Require(!again.GetProperty("due").GetBoolean() && !again.GetProperty("first").GetBoolean(),"The tour is offered at a later start.");
                        var gameRows=Ask(new {kind="catalog",mode="game"});
                        Require(gameRows.GetProperty("rows").GetArrayLength()==install.GameFields.Count,"The list of game settings is not complete.");
                        // A mod's settings file, from the page's requests to the profile's folder and back.
                        var store=second.Mods.Store; var set=store.Create("Bridge");
                        string library=Path.Combine(store.LibraryRoot,"bridge-mod","v1");
                        Install.Write(Path.Combine(library,"files","mods","Bridge.asi"),"inert"); Install.Write(Path.Combine(library,"files","mods","Bridge.ini"),"a=1\n");
                        Install.Write(Path.Combine(library,"mod.json"),new JsonCodec().Serialize(new LibraryMod { Id="bridge-mod", Name="Bridge", Version="v1", Repo="a/b", Files=new List<string>{"mods/Bridge.asi","mods/Bridge.ini"}, Needs=new List<string>(), Assets=new List<ModAsset>(), LeftOut=new List<string>() }));
                        store.Change(set.Id,x=>x.Mods.Add(new ProfileMod { Id="bridge-mod", Name="Bridge", Version="v1", Enabled=true })); store.Sync(store.Profile(set.Id));
                        string chosen=withGame.ModProfile; withGame.ModProfile=set.Id;
                        Ask(new {kind="navigate",page="Mods"}); Ask(new {kind="mods",action="open",id="bridge-mod"});
                        JsonElement Files(object request)=>Ask(request).GetProperty("mods").GetProperty("detail").GetProperty("config");
                        var listed=Files(new {kind="mods",action="config",id="bridge-mod"});
                        Require(listed.GetProperty("place").GetString()=="mods/Bridge.ini" && listed.GetProperty("text").GetString()=="a=1\n","A mod's settings file is not shown on its page.");
                        string edited=Path.Combine(store.Live(set.Id),"mods","Bridge.ini");
                        Require(Files(new {kind="mods",action="config-save",id="bridge-mod",place="mods/Bridge.ini",text="a=2\n"}).GetProperty("text").GetString()=="a=2\n" && File.ReadAllText(edited)=="a=2\n","A mod's settings file did not save.");
                        Require(!Files(new {kind="mods",action="config-default",id="bridge-mod",place="mods/Bridge.ini"}).GetProperty("files")[0].GetProperty("changed").GetBoolean() && File.ReadAllText(edited)=="a=1\n","A mod's settings file did not go back to its default.");
                        bool outside=false;
                        try { Ask(new {kind="mods",action="config-save",id="bridge-mod",place="../profile.json",text="{}"}); } catch(ArgumentException) { outside=true; }
                        Require(outside && store.Profile(set.Id).Mods.Count==1,"A page request wrote outside the mod's settings files.");
                        // The player's name cleared while a mod's own file still holds the last one: said, with the mod's name.
                        string online=Path.Combine(store.LibraryRoot,"verity-online","v1");
                        Install.Write(Path.Combine(online,"files","mods","duomp.dll"),"inert");
                        Install.Write(Path.Combine(online,"mod.json"),new JsonCodec().Serialize(new LibraryMod { Id="verity-online", Name="Duomp", Version="v1", Repo="a/c", Files=new List<string>{"mods/duomp.dll"}, Needs=new List<string>(), Assets=new List<ModAsset>(), LeftOut=new List<string>() }));
                        store.Change(set.Id,x=>x.Mods.Add(new ProfileMod { Id="verity-online", Name="Duomp", Version="v1", Enabled=true })); store.Sync(store.Profile(set.Id));
                        Install.Write(Path.Combine(store.Live(set.Id),"mods","duomp","online.ini"),"name=Lucia\nlook=0\n"); Ask(new {kind="navigate",page="Settings"});
                        JsonElement Launch(string name) {
                            var nodes=Nodes(Ask(new {kind="poll"}).GetProperty("tree")).ToList(); var tabButton=nodes.Single(n=>Kind(n)=="button" && n.GetProperty("text").GetString()=="Launch");
                            var box=Nodes(Ask(new {kind="click",id=tabButton.GetProperty("id").GetInt32()}).GetProperty("tree")).Single(n=>Kind(n)=="text" && Name(n)=="Player name");
                            return Ask(new {kind="set",id=box.GetProperty("id").GetInt32(),value=name});
                        }
                        Launch("Lucia"); string cleared=Launch("").GetProperty("message").GetString();
                        Require(!withGame.Advanced.ContainsKey(Launcher.NameKey) && cleared.Contains("Duomp has a name in its own settings file"),"Clearing the name does not say which mod keeps it: "+cleared);
                        withGame.ModProfile=chosen;
                        string choice=option.Choices[0].Trim();
                        Require(!Ask(new {kind="catalog-set",mode="game",key=option.Key,value=choice}).GetProperty("failed").GetBoolean() &&
                            Install.ReadIni(install.SettingsFile(withGame))[option.Key]==choice,"A game setting did not reach the title's settings file.");
                        Ask(new {kind="navigate",page="Settings"});
                        var gameTree=Ask(new {kind="poll"}).GetProperty("tree");
                        var gameTab=Nodes(gameTree).Single(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString()=="Game");
                        var gameList=Nodes(Ask(new {kind="click",id=gameTab.GetProperty("id").GetInt32()}).GetProperty("tree")).Single(n=>n.GetProperty("type").GetString()=="catalog").GetProperty("data");
                        Require(gameList.GetProperty("note").ValueKind==JsonValueKind.Null && gameList.GetProperty("values").GetProperty(option.Key).GetString()==choice,"The Game tab does not show what the settings file holds.");
                        Require(Ask(new {kind="catalog-set",mode="game",key=option.Key,value="not-an-option"}).GetProperty("failed").GetBoolean(),"A value the game does not offer was saved.");
                        // Decided on Advanced instead: the row says where, and by what.
                        withGame.Advanced[option.Env]="1";
                        var lockedBy=Nodes(Ask(new {kind="poll"}).GetProperty("tree")).Single(n=>n.GetProperty("type").GetString()=="catalog").GetProperty("data").GetProperty("locked");
                        Require(lockedBy.GetProperty(option.Key).GetString()=="Set on Advanced: "+option.Env,"A game setting an Advanced variable decides does not say so."); withGame.Advanced.Remove(option.Env);
                        Ask(new {kind="catalog-set",mode="game",key=option.Key,value="default"});
                        Require(Install.ReadIni(install.SettingsFile(withGame))[option.Key]=="default","A game setting did not go back to default.");
                        Require(!second.Visible,"The WinForms logic host became visible.");
                    }
                    Require(!host.Visible,"The WinForms logic host became visible.");
                    bool rejected=false;
                    try { Dispatch(new {kind="click",id}); } catch(InvalidOperationException) { rejected=true; }
                    Require(rejected,"A stale control ID was accepted.");
                }
                File.WriteAllText(report,"PASS: mods (layouts, install, update, profiles, share codes, refusals), hidden C# bridge, settings persistence, settings tabs, page schemas, hardware wizard tiers, JSON round-trip, and stale-control rejection."+Environment.NewLine+
                    "PASS (1.3.58): tour offered once and remembered, Settings switches and Advanced list agree and write the same variables, Game list to the title's settings file, player name, saves window (background search, slot lines, copy with backup, use in place and back), mods' settings files (list, edit, encodings, default, every version kept), player name in multiplayer mods, refusals said once, a page that stays the same between polls."+Environment.NewLine+
                    "PASS (1.3.58, saves window): own data folder remembered and gone back to, copies always home, backups listed and put back, a profile that cannot be written, a folder that is gone, saves that changed, a copy cut short, any runtime running."+Environment.NewLine+
                    "PASS (1.3.58, pre-releases): the switch in both windows, saved at once, the question, both searches, Reset all."+Environment.NewLine+
                    "PASS (1.3.58, benchmark): starts and every kind of ending, "+BenchmarkTests.Faults.Length+" faults of its copies and results, the credit's link."+Environment.NewLine+
                    "PASS (1.3.58, benchmark's download): the button waits for it, "+BenchmarkSaveTests.Cases.Length+" cases of the network, the zip, the disk and two launchers, no network used."+Environment.NewLine+
                    "PASS (1.3.58, crash report): offered once after a bad end, also at the next start; silent after a normal one; copy, GitHub, Fluxer, logs and close."+Environment.NewLine+
                    fallback+Environment.NewLine+
                    "PASS (1.3.58, advice): only what is ticked, a copy first, a failure in the middle, a file in use, undo, keep remembered for the same settings and PC, a changed profile, damaged and stopped runs, before and after.");
            } finally { SaveSearch.ProcessNames=programs; Directory.Delete(root,true); }
        }
    }
}
