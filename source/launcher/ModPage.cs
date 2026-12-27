using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Windows.Forms;

namespace Liveleek {
    /// The Mods page's side of the bridge: messages from the page to ModManager.
    internal sealed partial class Launcher {
        ModManager mods;
        internal ModManager Mods => mods ??= new ModManager(install,()=>profile,()=>install.Save(profile),()=>Running);

        static string Given(JsonElement request,string key) { return request.TryGetProperty(key,out var v) && v.ValueKind==JsonValueKind.String ? v.GetString() : null; }
        static bool Yes(JsonElement request,string key) { return request.TryGetProperty(key,out var v) && v.ValueKind==JsonValueKind.True; }
        void WebMods(JsonElement request) {
            string action=Given(request,"action"), id=Given(request,"id"), name=Given(request,"name");
            if(page!="Mods" && !(page=="Play" && (action=="switch" || action=="toggle"))) throw new InvalidOperationException("Open Mods first.");
            Action idle=()=>{ if(Mods.Busy) throw new InvalidOperationException("Wait for the mod that is installing now."); };
            Action closed=()=>{ if(Running) throw new InvalidOperationException("Close the game first."); };
            switch(action) {
                case "look": Mods.Look(Given(request,"text"),Given(request,"category"),Given(request,"sort"),Yes(request,"all"),request.GetProperty("limit").GetInt32()); break;
                case "refresh": Mods.Refresh(true); break;
                case "open": Mods.Open(id); break;
                case "close": Mods.Close(); break;
                case "stop": Mods.Stop(); break;
                case "install": Mods.Install(id,Given(request,"version"),Given(request,"installKind")); break;
                case "install-kind": idle(); Mods.SetInstallKind(id,Given(request,"installKind")); break;
                case "companion-mode":
                    bool? close=request.TryGetProperty("close",out var cl) && (cl.ValueKind==JsonValueKind.True || cl.ValueKind==JsonValueKind.False) ? cl.GetBoolean() : (bool?)null;
                    idle(); Mods.SetCompanionMode(id,Given(request,"mode"),close); break;
                case "vise-coexist": closed(); idle(); Mods.SetViseCoexist(Given(request,"mode")); break;
                case "launch-tool": LaunchModTool(id,false); break;
                case "run-installer": LaunchModTool(id,true); break;
                case "copy-live":
                    string liveCopy=Mods.Store.LiveFor(profile.ModProfile) ?? throw new InvalidOperationException("Choose a profile first.");
                    Directory.CreateDirectory(liveCopy); CrashClipboard(liveCopy); break;
                case "update-all": Mods.UpdateAll(); break;
                case "toggle": Mods.Toggle(id,Yes(request,"value")); break;
                case "remove": Mods.Remove(id); break;
                case "repair": Mods.Repair(); break;
                // 1.3.58: the settings files of the mod that is open (ModConfig.cs).
                case "config": Mods.Config(id,Given(request,"place")); break;
                case "config-save": idle(); Mods.ConfigSave(id,Given(request,"place"),Given(request,"text")); break;
                case "config-default": idle(); Mods.ConfigDefault(id,Given(request,"place")); break;
                case "config-name": idle(); Mods.ConfigName(id); break;
                case "switch": closed(); profile.ModsEnabled=Yes(request,"value"); install.Save(profile); ViseBridge.Sync(install,profile,Mods.Store); break;
                case "profile": closed(); idle(); Mods.Store.Profile(id); profile.ModProfile=id; install.Save(profile); ViseBridge.Sync(install,profile,Mods.Store); break;
                case "profile-new": closed(); idle(); profile.ModProfile=Mods.Store.Create(name).Id; install.Save(profile); break;
                case "profile-rename": idle(); Mods.Store.Rename(id,name); break;
                case "profile-copy": closed(); idle(); profile.ModProfile=Mods.Store.Duplicate(id).Id; install.Save(profile); break;
                case "profile-delete":
                    closed(); idle(); Mods.Store.DeleteProfile(id);
                    if(profile.ModProfile==id) { var next=Mods.Store.Profiles().FirstOrDefault(); profile.ModProfile=next==null?"":next.Id; install.Save(profile); }
                    break;
                case "share": CrashClipboard(Mods.Share()); break;
                case "share-save": { string to=ModsFile(DialogOwner,Mods.ShareFile()); if(to!=null) Mods.SaveShare(to); break; }
                case "code-open": { string from=ModsFile(DialogOwner,null); if(from!=null) Mods.OpenCode(from); break; }
                case "code-newest": idle(); Mods.TakeNewest(id); break;
                case "code-skip": Mods.LeaveOut(id); break;
                case "not-needed": idle(); Mods.SetNeeded(id,Given(request,"need"),!Yes(request,"value")); break;
                case "code": Mods.ReadCode(Given(request,"text")); break;
                case "code-use": closed(); Mods.UseCode(Given(request,"into")=="here"); break;
                case "folder":
                    string live=Mods.Store.LiveFor(profile.ModProfile) ?? throw new InvalidOperationException("Choose a profile first.");
                    Directory.CreateDirectory(live); CrashOpen(live); break;
                case "source": CrashOpen(ModCatalog.Page); break;
                case "web":
                    var mod=Mods.Catalog.Find(id);
                    if(mod==null || !Uri.TryCreate(mod.Page,UriKind.Absolute,out var link) || link.Scheme!=Uri.UriSchemeHttps) throw new InvalidOperationException("This mod has no page.");
                    CrashOpen(link.AbsoluteUri); break;
                default: throw new ArgumentException("Unknown launcher message.");
            }
        }
        /// The file to write a code to (with the name to offer), or to read one from (null); null when the player cancels.
        internal static Func<IWin32Window,string,string> ModsFile=(owner,name)=>{
            const string kinds="Liveleek mods (*"+ModCode.Extension+")|*"+ModCode.Extension;
            using(FileDialog dialog=name==null ? new OpenFileDialog { Filter=kinds+"|All files (*.*)|*.*", CheckFileExists=true } : new SaveFileDialog { Filter=kinds, FileName=name, AddExtension=true, OverwritePrompt=true }) {
                dialog.RestoreDirectory=true; return dialog.ShowDialog(owner)==DialogResult.OK ? dialog.FileName : null;
            }
        };
        /// The pictures the page asked for that are ready; it asks again for the others.
        object WebPictures(JsonElement request) {
            var ready=new Dictionary<string,string>();
            foreach(var x in request.GetProperty("ids").EnumerateArray().Take(40)) { string id=x.GetString(); string picture=Mods.Picture(id,false); if(picture!=null) ready[id]=picture; }
            string large=Given(request,"large"), big=large==null?null:Mods.Picture(large,true);
            return new { kind="pictures", pictures=ready, large=big==null?null:new { id=large, picture=big } };
        }
        /// For Play: the switch, active profile summary, and any active handoff launcher notice.
        object ModsLine() {
            var p=Mods.Active;
            var handoff=p==null || !profile.ModsEnabled ? null : Mods.ActiveHandoff(p);
            return new { enabled=profile.ModsEnabled, name=p==null?null:p.Name, on=p==null?0:p.Mods.Count(x=>x.Enabled), handoff };
        }
        /// Said again when the game has ended: at the start the window goes away at once.
        string modsNote;
        /// Before a start: the profile's folder as its mods are now.
        void PrepareMods() {
            modsNote=null;
            if(!profile.ModsEnabled) return;
            if(mods!=null && mods.Busy) throw new InvalidOperationException("Wait for the mod that is installing now.");
            var p=Mods.Active; if(p==null) return;
            try { modsNote=ModManager.Older(Mods.Store.Sync(p)); if(modsNote!=null) message.Text=modsNote; }
            catch(Exception e) when(e is IOException || e is UnauthorizedAccessException) { throw new InvalidOperationException("The mod profile "+p.Name+" could not be prepared. "+e.Message); }
            ViseBridge.Sync(install,profile,Mods.Store);
            // Mend tried when Liveleek opened, and had no connection or was stopped.
            if(Mods.Store.WrongVise(p)) message.Text=modsNote="VISE could not be replaced with the right files, so mods that need it do nothing. Press Repair in Mods.";
            // 1.3.58: the player name of Settings, in the mods that keep one in a file (ModNames).
            // A file that cannot be written leaves that mod its old name and does not stop the start.
            string name=UsableName(profile);
            if(!profile.NameInMods || name==null) return;
            var failed=new List<string>();
            Mods.Store.WriteNames(p,name,failed,id=>Mods.IsMultiplayerMod(id));
            if(failed.Count>0) message.Text=modsNote=String.Join(" and ",failed)+(failed.Count==1 ? " keeps its" : " keep their")+" old player name: the settings file could not be read or written.";
        }
    }
}
