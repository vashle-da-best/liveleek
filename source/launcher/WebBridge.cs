using System;
using System.Collections.Generic;
using System.Linq;
using System.Globalization;
using System.Text.Json;
using System.Windows.Forms;

namespace Liveleek {
    // Transitional presentation adapter: reuse the supplied page builders and their event
    // handlers, but never show their controls. Only HTML controls are displayed by Photino.
    internal sealed partial class Launcher {
        readonly bool webBackend;
        bool webMinimizeRequested;
        internal bool WebCloseRequested => webCloseRequested;
        bool webCloseRequested;
        internal IntPtr WebWindowHandle;
        IWin32Window DialogOwner => webBackend && WebWindowHandle!=IntPtr.Zero ? new WindowOwner(WebWindowHandle) : this;
        sealed class WindowOwner : IWin32Window {
            public IntPtr Handle { get; }
            public WindowOwner(IntPtr handle) { Handle=handle; }
        }
        internal bool WebRunning => Running || benchmark!=null;
        internal static string[] Pages => LauncherPages;
        /// Bench: the controls of the page shown, all of them or those that have a window of their own.
        internal int ControlCount(bool created) {
            int count=0;
            var pending=new Stack<Control>(); pending.Push(main);
            while(pending.Count>0) {
                var c=pending.Pop();
                if(!created || c.IsHandleCreated) count++;
                foreach(Control child in c.Controls) pending.Push(child);
            }
            return count;
        }
        internal bool TakeMinimizeRequest() { bool result=webMinimizeRequested; webMinimizeRequested=false; return result; }
        readonly Dictionary<Control,int> webIds=new Dictionary<Control,int>();
        readonly Dictionary<int,Control> webControls=new Dictionary<int,Control>();
        int nextWebId;
        int WebId(Control c) {
            if(!webIds.TryGetValue(c,out int id)) { id=++nextWebId; webIds[c]=id; }
            webControls[id]=c;
            return id;
        }
        internal int WebPad() {
            // The benchmark takes no input from the pad, so Stop can be reached with it.
            if(Running && benchmark==null || WebWindowHandle==IntPtr.Zero || GetForegroundWindow()!=WebWindowHandle) return -1;
            return TryReadController(out int buttons) ? buttons : -1;
        }
        /// The state the page was last answered with, as text; null: it must be told in full.
        string webShown;
        /// A state sent without being asked for: the page may be waiting for an answer and leave it.
        internal void WebPushed() { webShown=null; }
        /// The answer to a message, as text. To a poll that finds nothing new it is only "same". The page
        /// asks every 0.8 seconds, and Photino never frees the text of a message it sends (its issue #165):
        /// the whole state each time held 4 GB after four hours of an open launcher (1.3.58).
        internal string WebAnswer(JsonElement request) {
            string kind=request.GetProperty("kind").GetString();
            var answer=WebDispatch(request);
            string text=JsonSerializer.Serialize(answer);
            if(kind=="pad" || kind=="pictures" || kind=="catalog") return text;
            if(kind=="poll" && text==webShown) return "{\"kind\":\"same\"}";
            webShown=text;
            return text;
        }
        internal object WebDispatch(JsonElement request) {
            string kind=request.GetProperty("kind").GetString();
            if(kind=="pad") return new { kind="pad", buttons=WebPad() };
            if(kind=="pictures") return WebPictures(request);
            if(kind=="catalog") return WebCatalogRows(request.GetProperty("mode").GetString()=="advanced");
            switch(kind) {
                case "ready": case "poll": break;
                case "navigate":
                    string name=request.GetProperty("page").GetString();
                    if(!LauncherPages.Contains(name)) throw new ArgumentException("Unknown page.");
                    ShowPage(name); break;
                case "launch":
                    if(page!="Play") throw new InvalidOperationException("Open Play first.");
                    Launch(); break;
                case "console":
                    if(page!="Play") throw new InvalidOperationException("Open Play first.");
                    string console=request.GetProperty("value").GetString();
                    if(console!="Xbox Series X" && console!="Xbox Series S") throw new ArgumentException("Unknown console profile.");
                    Apply(()=>{ profile.Console=console=="Xbox Series S"?"series-s":"series-x"; Save(); }); break;
                case "set":
                    ChangeWebControl(request.GetProperty("id").GetInt32(),request.GetProperty("value")); break;
                case "mods": WebMods(request); break;
                case "catalog-set": WebCatalogSet(request); break;
                case "catalog-reset": WebCatalogReset(); break;
                case "tour": WebTourDone(); break;
                case "news": WebNews(request); break;
                case "saves": WebSaves(request); break;
                case "benchmark": WebBenchmark(request); break;
                case "crash": WebCrash(request); break;
                case "click":
                    var target=FindWebControl(request.GetProperty("id").GetInt32());
                    if(!(target is PillButton button)) throw new InvalidOperationException("Not a button.");
                    button.WebClick(); break;
                default: throw new ArgumentException("Unknown launcher message.");
            }
            if(install.Reread) ShowReread();
            return WebSnapshot();
        }
        Control FindWebControl(int id) {
            if(!webControls.TryGetValue(id,out var c) || c.IsDisposed || !c.Enabled || !main.Contains(c))
                throw new InvalidOperationException("That control is no longer available. Refresh the page.");
            return c;
        }
        void ChangeWebControl(int id, JsonElement value) {
            var c=FindWebControl(id);
            switch(c) {
                case DarkCombo combo:
                    if(combo.DropDownStyle==ComboBoxStyle.DropDownList) {
                        int idx=value.GetInt32();
                        if(idx<0 || idx>=combo.Items.Count) throw new ArgumentException("Unknown option.");
                        if(combo.SelectedIndex!=idx) { combo.SelectedIndex=idx; combo.WebCommit(); }
                    } else {
                        string text=value.GetString() ?? "";
                        if(text.Length>4096) throw new ArgumentException("Input too long.");
                        if(combo.Text!=text) { combo.Text=text; combo.WebCommit(); }
                    }
                    break;
                case CheckBox check: check.Checked=value.GetBoolean(); break;
                case ListBox list:
                    int index=value.GetInt32();
                    if(index<0 || index>=list.Items.Count) throw new ArgumentException("Unknown list item.");
                    list.SelectedIndex=index; break;
                case TextBox box when !box.ReadOnly:
                    string input=value.GetString() ?? "";
                    if(input.Length>2_000_000) throw new ArgumentException("Input too long.");
                    box.Text=input; break;
                case NumericUpDown number:
                    decimal n=value.GetDecimal();
                    if(n<number.Minimum || n>number.Maximum) throw new ArgumentOutOfRangeException("value");
                    number.Value=n; break;
                default: throw new InvalidOperationException("This control is read-only.");
            }
        }
        internal object WebSnapshot() {
            string failure;
            try { failure=install.Check(profile); } catch(Exception error) { failure=error.Message; }
            bool running=Running || benchmark!=null;
            string output=profile.Resolution;
            try { if(output!="Profile default") output=install.Output(profile).Replace("x"," × "); } catch { }
            webControls.Clear();
            // A panel does not contain itself: without naming `main`, the root of the tree got a new
            // number in every answer, and the page redrew itself at each poll, every 0.8 seconds.
            foreach(var c in webIds.Keys.Where(c=>c.IsDisposed || (c!=main && !main.Contains(c))).ToArray()) webIds.Remove(c);
            bool failed=applyFailed;
            applyFailed=false;
            return new {
                kind="state", page, version=BuildIdentity.Version, message=message.Text, failed,
                running, ready=failure==null && !running,
                status=running?(benchmark!=null?"Benchmark running":"Game running"):failure==null?"Ready to play":"Setup needed",
                reason=running?"Session active":failure??install.ReadyLine(profile),
                fix=running?null:FixingTab(failure), console=ConsoleName(profile.Console),
                resolution=output, pacing=Install.RateLine(profile), rendering=Install.RenderingLine(profile),
                mods=page=="Mods"?Mods.View():page=="Play"?ModsLine():null,
                // On the other pages only its result, which comes up wherever the player is by then.
                benchmark=page=="Play" || benchmark==null && benchmarkResult!=null?BenchmarkView():null,
                tour=WebTour(), news=WebNews(), saves=WebSavesView(), crash=CrashView(),
                tree=page=="Play" || page=="Mods"?null:DescribeWeb(main)
            };
        }
        object DescribeWeb(Control c) {
            int id=WebId(c);
            if(c is PillButton b) return new { id, type="button", text=b.DisplayText??b.Text, enabled=b.Enabled, accent=b.Accent, selected=b.Selected, tab=b.TabNavigation };
            if(c is DarkCombo combo) return new { id, type=combo.DropDownStyle==ComboBoxStyle.DropDownList?"select":"editable", text=combo.Text,
                selected=combo.SelectedIndex, options=combo.Items.Cast<object>().Select(combo.GetItemText).ToArray(), enabled=combo.Enabled, name=combo.AccessibleName };
            if(c is CheckBox cb) return new { id, type="check", text=cb.Text, value=cb.Checked, enabled=cb.Enabled, name=cb.AccessibleName };
            if(c is TextBox tb) return new { id, type=tb.Multiline?"textarea":"text", text=tb.Text, enabled=tb.Enabled, readOnly=tb.ReadOnly, name=tb.AccessibleName,
                placeholder=tb.PlaceholderText, max=tb.MaxLength<1000 ? tb.MaxLength : 0, problem=tb.AccessibleDescription,
                // A text that is saved by a button of its own: whether it differs from what was saved.
                unsaved=tb.Tag is string saved ? tb.Text.Replace("\r\n","\n")!=saved.Replace("\r\n","\n") : (bool?)null };
            if(c is ListBox lb) return new { id, type="list", selected=lb.SelectedIndex, options=lb.Items.Cast<object>().Select(lb.GetItemText).ToArray(), enabled=lb.Enabled };
            if(c is NumericUpDown num) return new { id, type="number", value=num.Value, min=num.Minimum, max=num.Maximum, step=num.Increment, enabled=num.Enabled };
            if(c is Label l) return new { id, type="label", text=l.Text, heading=l.Font.Size>=16, muted=l.ForeColor==Theme.Muted, hint=l.AccessibleDescription };
            if(c is WebCatalog catalog) return new { id, type="catalog", data=WebCatalogValues(catalog.Advanced) };
            if(c is InputFrame) return c.Controls.Count>0 ? DescribeWeb(c.Controls[0]) : null;
            if(c is TableLayoutPanel table) {
                // Column/row positions preserve the original relationships between captions,
                // settings and their associated action buttons.
                var rows=new List<object>();
                var positioned=table.Controls.Cast<Control>().Select(child=>new {
                    child, row=table.GetRow(child), col=table.GetColumn(child)
                }).OrderBy(x=>x.row).ThenBy(x=>x.col);
                foreach(var group in positioned.GroupBy(x=>x.row))
                    rows.Add(group.Select(x=>new { col=x.col, node=DescribeWeb(x.child) }).ToArray());
                return new { id, type="table", columns=table.ColumnCount, rows, title=table.AccessibleName };
            }
            var children=c.Controls.Cast<Control>();
            // WinForms Top-docked children are laid out in reverse z order (catalog detail).
            if(!(c is FlowLayoutPanel) && children.Count()>1 && children.All(x=>x.Dock==DockStyle.Top)) children=children.Reverse();
            return new { id, type=c is FlowLayoutPanel?"flow":c is DashboardCard?"card":"group", children=children.Select(DescribeWeb).ToArray() };
        }
    }
}
