using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.IO;
using System.Linq;
using System.Threading;
using System.Threading.Tasks;
using System.Windows.Forms;
using LiveleekHardware;

namespace LiveleekSetup {
    /// The installer's window: borderless, the launcher's skyline behind a darkened left side,
    /// and five steps: welcome, folders, optimize (hardware wizard), extras, install.
    internal sealed class SetupForm : Form {
        const int Left0 = 56, ContentWidth = 600, BodyTop = 222;
        readonly Payload payload;
        readonly string[] steps = { "Welcome", "Folders", "Optimize", "Extras", "Install" };
        int step;
        readonly List<Control>[] pages = {
            new List<Control>(), new List<Control>(), new List<Control>(), new List<Control>(), new List<Control>()
        };
        readonly GlowButton next = new GlowButton("Next", true), back = new GlowButton("Back", false);
        readonly Painted close = new Painted(), minimize = new Painted();
        readonly PathField game = new PathField("Game folder"), target = new PathField("Install Liveleek in");
        readonly Toggle desktop = new Toggle { Checked = true }, startMenu = new Toggle { Checked = true };
        readonly Words title = new Words("", 22, true, Theme.Text), subtitle = new Words("", 10.5f);
        readonly Words welcome = new Words(""), status = new Words("", 10, false, Theme.Text), details = new Words("", 9);
        readonly Meter meter = new Meter();
        readonly List<ComponentCard> cards = new List<ComponentCard>();
        readonly Words extrasTotal = new Words("", 9.5f, false, Theme.Cyan);

        // Optimize step (Hardware Auto-Detect & Wizard) controls
        readonly Words optHardware = new Words("", 9.25f, true, Theme.Text);
        readonly Words optCapability = new Words("", 8.75f, false, Theme.Cyan);
        readonly Words optWarning = new Words("", 8.5f, false, Theme.Danger);
        readonly Toggle optApplyToggle = new Toggle { Checked = true };
        readonly Words optApplyLabel = new Words("Apply hardware-optimized settings to liveleek.json", 9.5f, true, Theme.Text);
        readonly Words optPresetCaption = new Words("Target base framerate (WITHOUT Frame Generation):", 9f, true, Theme.Text);
        readonly Choice optPresetBox = new Choice();
        readonly Words optPresetDetail = new Words("", 8.5f, false, Theme.Muted);
        readonly Words optFgCaption = new Words("Frame Generation (multiplies smoothness on top of base FPS):", 9f, true, Theme.Text);
        readonly Choice optFgBox = new Choice();
        readonly Words optFgDetail = new Words("", 8.5f, false, Theme.Cyan);
        readonly Words optDevStatus = new Words("", 8.5f, false, Theme.Muted);
        readonly GlowButton optDevButton = new GlowButton("Enable Dev Mode", false);
        readonly Toggle optRrToggle = new Toggle { Checked = false };
        readonly Words optRrLabel = new Words("DLSS Ray Reconstruction (downloads nvngx_dlssd.dll)", 8.75f, false, Theme.Text);

        HardwareSnapshot detectedHw;
        WizardRecommendation recommendation;
        bool optInitializedForTarget;
        string optLastTarget;

        List<Component> catalog;
        CancellationTokenSource cancel;
        bool installing, finished;
        string installedTo;

        /// `scale`: as if the screen had this scaling (previews and the self-test); 0 asks Windows.
        public SetupForm(Payload payload, float scale = 0) {
            this.payload = payload;
            fixedScale = scale;
            var screen = Screen.FromPoint(Cursor.Position);
            Dpi.Scale = scale > 0 ? scale : Dpi.For(Native.DpiAt(Cursor.Position), screen.WorkingArea.Size);
            Text = "Liveleek Setup";
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.Manual;
            AutoScaleMode = AutoScaleMode.None;   // Dpi.Scale does all of it
            ClientSize = new Size(Dpi.Px(Dpi.Width), Dpi.Px(Dpi.Height));
            Location = new Point(screen.WorkingArea.X + (screen.WorkingArea.Width - Width) / 2, screen.WorkingArea.Y + (screen.WorkingArea.Height - Height) / 2);
            BackColor = Theme.Base; ForeColor = Theme.Text;
            Font = Theme.Font(10);
            DoubleBuffered = true;
            Icon = Theme.AppIcon;
            KeyPreview = true;

            Add(-1, title, Left0, 148, ContentWidth, 50);
            Add(-1, subtitle, Left0 + 1, 200, ContentWidth - 1, 22);
            subtitle.SingleLine = true;

            // 0: Welcome
            Add(0, welcome, Left0, BodyTop + 22, ContentWidth, 320);

            // 1: Folders
            Add(1, game, Left0, BodyTop + 20, ContentWidth, 92);
            Add(1, target, Left0, BodyTop + 128, ContentWidth, 92);
            Add(1, new Words("Desktop shortcut", 10, true, Theme.Text), Left0 + 60, BodyTop + 250, 220, 24);
            Add(1, desktop, Left0, BodyTop + 247, 46, 26);
            Add(1, new Words("Start menu shortcut", 10, true, Theme.Text), Left0 + 340, BodyTop + 250, 240, 24);
            Add(1, startMenu, Left0 + 280, BodyTop + 247, 46, 26);
            game.Browse.Click += (s, e) => Pick(game, "Choose the folder that holds " + Engine.GameName);
            target.Browse.Click += (s, e) => Pick(target, "Choose where to install Liveleek");
            game.Box.TextChanged += (s, e) => GameChanged();
            target.Box.TextChanged += (s, e) => Validate();

            // 2: Optimize (Hardware Wizard)
            int y = BodyTop + 4;
            Add(2, optHardware, Left0, y, ContentWidth, 36); y += 36;
            Add(2, optCapability, Left0, y, ContentWidth, 20); y += 22;
            Add(2, optWarning, Left0, y, ContentWidth, 66); y += 70;
            Add(2, optApplyToggle, Left0, y, 46, 26);
            Add(2, optApplyLabel, Left0 + 58, y + 3, ContentWidth - 58, 24); y += 34;
            Add(2, optPresetCaption, Left0, y, ContentWidth, 20); y += 22;
            Add(2, optPresetBox, Left0, y, ContentWidth, 28); y += 30;
            Add(2, optPresetDetail, Left0, y + 2, ContentWidth, 34); y += 38;
            Add(2, optFgCaption, Left0, y, ContentWidth, 20); y += 22;
            Add(2, optFgBox, Left0, y, ContentWidth, 28); y += 30;
            Add(2, optFgDetail, Left0, y + 2, ContentWidth, 33); y += 36;
            Add(2, optRrToggle, Left0, y, 46, 26);
            Add(2, optRrLabel, Left0 + 58, y + 3, ContentWidth - 58, 24); y += 28;
            Add(2, optDevStatus, Left0, y + 2, ContentWidth - 168, 34);
            Add(2, optDevButton, Left0 + ContentWidth - 156, y + 2, 156, 34);

            optApplyToggle.Changed += (s, e) => UpdateOptimizeControls();
            optPresetBox.SelectedIndexChanged += (s, e) => UpdateOptimizeReadout();
            optFgBox.SelectedIndexChanged += (s, e) => UpdateOptimizeReadout();
            optDevButton.Click += (s, e) => EnableDeveloperModeClicked();

            // 3: Extras: cards are made when the page opens (they depend on the install folder & wizard choices).
            Add(3, extrasTotal, Left0, 652, 310, 22);

            // 4: Install
            Add(4, status, Left0, BodyTop + 24, ContentWidth, 48);
            Add(4, meter, Left0, BodyTop + 80, ContentWidth, 10);
            Add(4, details, Left0, BodyTop + 104, ContentWidth, 300);

            Add(-1, back, Left0 + ContentWidth - 150 - 12 - 120, 640, 120, 42);
            Add(-1, next, Left0 + ContentWidth - 150, 640, 150, 42);
            back.Click += (s, e) => Go(step - 1);
            next.Click += (s, e) => Next();

            foreach (var (button, glyph) in new[] { (close, "✕"), (minimize, "—") }) {
                button.Cursor = Cursors.Hand; button.Text = glyph;
                bool hot = false;
                button.MouseEnter += (s, e) => { hot = true; button.Invalidate(); };
                button.MouseLeave += (s, e) => { hot = false; button.Invalidate(); };
                var b = button;
                button.Paint += (s, e) => {
                    Theme.Smooth(e.Graphics);
                    if (hot) using (var fill = new SolidBrush(b == close ? Color.FromArgb(200, 180, 40, 90) : Color.FromArgb(120, Theme.Card2))) e.Graphics.FillRectangle(fill, b.ClientRectangle);
                    using (var f = Theme.Font(10)) TextRenderer.DrawText(e.Graphics, b.Text, f, b.ClientRectangle, Theme.Text, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter);
                };
            }
            Add(-1, close, Dpi.Width - 46, 0, 46, 34);
            Add(-1, minimize, Dpi.Width - 92, 0, 46, 34);
            Arrange();
            close.Click += (s, e) => Close();
            minimize.Click += (s, e) => WindowState = FormWindowState.Minimized;

            Prefill();
            Go(0);
        }

        /// Where everything stands at 96 dpi; Arrange puts it there for the present scale.
        readonly Dictionary<Control, Rectangle> places = new Dictionary<Control, Rectangle>();
        readonly float fixedScale;
        void Add(int page, Control c, int x, int y, int w, int h) {
            places[c] = new Rectangle(x, y, w, h);
            Controls.Add(c);
            if (page >= 0) pages[page].Add(c);
        }
        void Arrange() {
            SuspendLayout();
            Font = Theme.Font(10);
            foreach (var place in places) {
                var r = place.Value;
                if (place.Key is Choice choice) choice.Rescale();
                place.Key.Bounds = Dpi.Px(r.X, r.Y, r.Width, r.Height);
                (place.Key as Painted)?.Rescale();
            }
            ResumeLayout();
        }

        /// Moved to a screen with other scaling, or the scaling was changed while it is open.
        protected override void WndProc(ref Message m) {
            const int DpiChanged = 0x02E0;
            if (m.Msg == DpiChanged && fixedScale == 0) {
                var to = Native.RectAt(m.LParam);
                float scale = Dpi.For((int)m.WParam & 0xFFFF, Screen.FromRectangle(to).WorkingArea.Size);
                if (scale != Dpi.Scale) {
                    Dpi.Scale = scale;
                    Bounds = new Rectangle(to.X, to.Y, Dpi.Px(Dpi.Width), Dpi.Px(Dpi.Height));
                    Arrange();
                    Invalidate(true);
                }
                m.Result = IntPtr.Zero;
                return;
            }
            base.WndProc(ref m);
        }

        // ------------------------------------------------------------ backdrop

        protected override void OnPaintBackground(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            var all = ClientRectangle;
            Theme.Cover(g, Theme.Skyline, all, 0.85f);
            using (var shade = new LinearGradientBrush(all, Color.FromArgb(248, Theme.Base), Color.FromArgb(0, Theme.Base), LinearGradientMode.Horizontal)) {
                var blend = new ColorBlend {
                    Colors = new[] { Color.FromArgb(250, Theme.Base), Color.FromArgb(242, Theme.Base), Color.FromArgb(150, Theme.Base), Color.FromArgb(20, Theme.Base) },
                    Positions = new[] { 0f, 0.58f, 0.76f, 1f }
                };
                shade.InterpolationColors = blend;
                g.FillRectangle(shade, all);
            }
            using (var top = new LinearGradientBrush(new Rectangle(0, 0, all.Width, Dpi.Px(120)), Color.FromArgb(160, Theme.Base), Color.FromArgb(0, Theme.Base), LinearGradientMode.Vertical))
                g.FillRectangle(top, 0, 0, all.Width, Dpi.Px(120));
            var logo = Theme.Logo;
            float logoWidth = logo.Width * 64f / logo.Height;
            g.DrawImage(logo, Dpi.Px(Left0, 34, logoWidth, 64));
            float x = Left0 + logoWidth + 18;
            using (var word = Theme.Made("Segoe UI Black", 24, FontStyle.Bold))
            using (var brush = new LinearGradientBrush(Dpi.Px(x, 38, 260, 40), Theme.Cyan, Theme.Violet, LinearGradientMode.Horizontal))
                g.DrawString("LIVELEEK", word, brush, Dpi.Px(x - 4), Dpi.Px(34));
            using (var f = Theme.Semibold(9.5f))
                TextRenderer.DrawText(g, "SETUP  ·  " + (payload?.Version ?? ""), f, new Point(Dpi.Px(x), Dpi.Px(78)), Theme.Muted, TextFormatFlags.NoPrefix);
            int sx = Dpi.Px(Left0);
            for (int i = 0; i < steps.Length; i++) {
                bool now = i == step, done = i < step;
                string name = (done ? "✓ " : "") + steps[i];
                using (var f = now ? Theme.Semibold(9.5f) : Theme.Font(9.5f)) {
                    var pill = new RectangleF(sx, Dpi.Px(120), TextRenderer.MeasureText(name, f).Width + Dpi.Px(24), Dpi.Px(26));
                    using (var path = Theme.Round(pill, pill.Height / 2)) {
                        if (now) using (var fill = new LinearGradientBrush(pill, Color.FromArgb(90, Theme.Violet), Color.FromArgb(60, Theme.Purple), LinearGradientMode.Horizontal)) g.FillPath(fill, path);
                        using (var pen = new Pen(now ? Theme.Violet : done ? Color.FromArgb(120, Theme.Cyan) : Theme.Line)) g.DrawPath(pen, path);
                    }
                    TextRenderer.DrawText(g, name, f, Rectangle.Round(pill), now ? Theme.Text : done ? Theme.Cyan : Theme.Muted,
                        TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                    sx += (int)pill.Width + Dpi.Px(8);
                }
            }
            using (var pen = new Pen(Color.FromArgb(70, Theme.Violet))) g.DrawRectangle(pen, 0, 0, all.Width - 1, all.Height - 1);
        }

        protected override void OnMouseDown(MouseEventArgs e) {
            base.OnMouseDown(e);
            if (e.Button != MouseButtons.Left) return;
            Native.ReleaseCapture();
            Native.SendMessage(Handle, Native.WM_NCLBUTTONDOWN, (IntPtr)Native.HTCAPTION, IntPtr.Zero);
        }

        protected override void OnFormClosing(FormClosingEventArgs e) {
            if (installing) {
                if (MessageBox.Show(this, "Stop the install? Files copied so far stay in the install folder.", "Liveleek Setup",
                    MessageBoxButtons.YesNo, MessageBoxIcon.Warning) != DialogResult.Yes) { e.Cancel = true; return; }
                cancel?.Cancel();
            }
            base.OnFormClosing(e);
        }

        protected override void OnKeyDown(KeyEventArgs e) {
            if (e.KeyCode == Keys.Escape && !installing) Close();
            base.OnKeyDown(e);
        }

        // ------------------------------------------------------------ steps

        void Go(int to) {
            if (to < 0 || to > 4) return;
            step = to;
            if (step == 2) PrepareOptimizeStep();
            if (step == 3) MakeCards();
            for (int i = 0; i < pages.Length; i++) foreach (var c in pages[i]) c.Visible = i == step;
            foreach (var card in cards) card.Visible = step == 3;
            if (step == 2) UpdateOptimizeControls();
            back.Visible = step == 1 || step == 2 || step == 3;
            switch (step) {
                case 0:
                    var existing = Engine.RememberedInstall() ?? (Engine.IsInstall(target.Box.Text.Trim()) ? target.Box.Text.Trim() : null);
                    title.Text = existing != null ? "Update Liveleek" : "Welcome to Liveleek";
                    subtitle.Text = "Version " + payload.Version;
                    welcome.Text =
                        "Setup puts Liveleek in its own folder inside your game's folder, detects your GPU, CPU and RAM to suggest optimized settings for your target framerate, " +
                        "and fetches the extras it uses (WebView2, NVIDIA DLSS & Frame Generation, and controller support).\n\n" +
                        (existing != null
                            ? "Liveleek " + Engine.VersionOf(existing) + " is installed in\n" + existing + "\n\nSetup updates it in place. Your settings, saves, caches, controls and DLLs stay unless you opt into re-optimizing.\n\n"
                            : "If Liveleek is already in the folder you choose, Setup updates it in place and keeps your settings, saves and caches.\n\n") +
                        "You need your own unpacked copy of the game: the folder that holds " + Engine.GameName + ".";
                    next.Text = "Get started";
                    next.Enabled = true;
                    break;
                case 1:
                    title.Text = "Where is your game?";
                    subtitle.Text = "Liveleek goes in a folder of its own next to the game's files.";
                    next.Text = "Next";
                    Validate();
                    break;
                case 2:
                    title.Text = "Hardware Optimization";
                    subtitle.Text = "Hypothetical base FPS estimates (without FG) until community benchmarks are added.";
                    next.Text = "Next";
                    next.Enabled = true;
                    break;
                case 3:
                    title.Text = "Extras";
                    subtitle.Text = "Pre-selected for your chosen preset · fetched from their makers and verified.";
                    next.Text = Engine.IsInstall(target.Box.Text.Trim()) ? "Update" : "Install";
                    next.Enabled = true;
                    Total();
                    break;
                case 4:
                    title.Text = Engine.IsInstall(target.Box.Text.Trim()) ? "Updating Liveleek" : "Installing Liveleek";
                    subtitle.Text = target.Box.Text.Trim();
                    next.Text = "Installing…";
                    next.Enabled = false;
                    break;
            }
            Invalidate();
        }

        void Next() {
            if (finished) { Finish(); return; }
            if (step == 0) Go(1);
            else if (step == 1) { if (Validate()) Go(2); }
            else if (step == 2) Go(3);
            else if (step == 3) { Go(4); Run(); }
        }

        // ------------------------------------------------------------ Optimize Wizard step

        void PrepareOptimizeStep() {
            string t = target.Box.Text.Trim();
            bool isUpdate = Engine.IsInstall(t) && File.Exists(Path.Combine(t, "liveleek.json"));
            if (!optInitializedForTarget || !Engine.Same(optLastTarget, t)) {
                optLastTarget = t;
                optInitializedForTarget = true;
                optApplyToggle.Checked = !isUpdate;
                optApplyLabel.Text = isUpdate
                    ? "Overwrite existing liveleek.json with hardware-optimized settings (backs up to .bak)"
                    : "Apply hardware-optimized settings to liveleek.json";
            }

            if (detectedHw == null) {
                detectedHw = HardwareAdvisor.DetectLocal();
                PopulateOptimizeFromSnapshot(detectedHw);
                // Refine via payload's `larp.exe gpu-caps` asynchronously for exact DXGI VRAM & ReBAR status.
                Task.Run(() => Engine.DetectHardware(payload)).ContinueWith(task => {
                    if (IsDisposed || task.IsFaulted || task.Result == null) return;
                    BeginInvoke(new Action(() => {
                        if (IsDisposed) return;
                        detectedHw = task.Result;
                        PopulateOptimizeFromSnapshot(detectedHw);
                    }));
                });
            } else {
                RefreshDevModeUi();
            }
        }

        void PopulateOptimizeFromSnapshot(HardwareSnapshot hw) {
            recommendation = HardwareAdvisor.Recommend(hw);
            optHardware.Text = hw.SummaryLine;
            optCapability.Text = recommendation.CapabilityHeadline;
            optWarning.Text = string.IsNullOrEmpty(hw.WarningMessage)
                ? "✓ Modern DXR hardware detected — tailored 20-series+ / modern GPU optimizations ready."
                : "⚠ " + hw.WarningMessage;
            optWarning.Color = string.IsNullOrEmpty(hw.WarningMessage) ? Theme.Good : Theme.Danger;

            optPresetBox.Items.Clear();
            foreach (var p in recommendation.Presets)
                optPresetBox.Items.Add(p.Title + "  —  " + p.BaseFpsLabel);
            int recPreset = Math.Max(0, recommendation.Presets.FindIndex(p => p.Recommended));
            if (optPresetBox.Items.Count > 0) optPresetBox.SelectedIndex = recPreset;

            optFgBox.Items.Clear();
            foreach (var f in recommendation.FrameGenChoices) optFgBox.Items.Add(f.Label);
            int recFg = Math.Max(0, recommendation.FrameGenChoices.FindIndex(f => f.Recommended));
            if (optFgBox.Items.Count > 0) optFgBox.SelectedIndex = recFg;

            optRrToggle.Checked = recommendation.Presets[recPreset].RecommendRayReconstruction;
            RefreshDevModeUi();
            UpdateOptimizeReadout();
            UpdateOptimizeControls();
        }

        void UpdateOptimizeControls() {
            bool on = optApplyToggle.Checked;
            optPresetBox.Enabled = on;
            optFgBox.Enabled = on;
            bool allowRr = on && detectedHw != null && detectedHw.SupportsDlss && CurrentPreset()?.RayTracing == true;
            optRrToggle.Visible = step == 2 && detectedHw != null && detectedHw.SupportsDlss;
            optRrLabel.Visible = optRrToggle.Visible;
            optRrToggle.Enabled = allowRr;
        }

        void UpdateOptimizeReadout() {
            var p = CurrentPreset();
            var fg = CurrentFg();
            if (p != null) {
                optPresetDetail.Text = p.Description;
                optRrToggle.Enabled = optApplyToggle.Checked && detectedHw != null && detectedHw.SupportsDlss && p.RayTracing;
                if (!p.RayTracing) optRrToggle.Checked = false;
            }
            if (p != null && fg != null && detectedHw != null) {
                optFgDetail.Text = HardwareAdvisor.DisplayedFpsText(p, fg, detectedHw.ScreenRefreshHz) + " · " + fg.Note;
            }
        }

        void RefreshDevModeUi() {
            bool devOn = HardwareAdvisor.IsDeveloperModeEnabled();
            if (detectedHw != null) detectedHw.DeveloperModeEnabled = devOn;
            optDevStatus.Text = devOn
                ? "✓ Windows Developer Mode is enabled (disables D3D12 background driver shader work)."
                : "Windows Developer Mode is off. Enabling it boosts D3D12 stability & frame times (requires Admin).";
            optDevStatus.Color = devOn ? Theme.Good : Theme.Muted;
            optDevButton.Text = devOn ? "Dev Mode On" : "Enable Dev Mode";
            optDevButton.Enabled = !devOn;
        }

        void EnableDeveloperModeClicked() {
            var res = HardwareAdvisor.TryEnableDeveloperMode();
            RefreshDevModeUi();
            if (!res.Ok) {
                var open = MessageBox.Show(this, res.Message + "\n\nOpen Windows Developer Settings instead?",
                    "Windows Developer Mode", MessageBoxButtons.YesNo, MessageBoxIcon.Information);
                if (open == DialogResult.Yes) HardwareAdvisor.OpenDeveloperSettings();
            }
        }

        TargetPreset CurrentPreset() {
            if (recommendation == null || recommendation.Presets.Count == 0) return null;
            int idx = optPresetBox.SelectedIndex;
            if (idx < 0 || idx >= recommendation.Presets.Count) idx = 0;
            return recommendation.Presets[idx];
        }

        FrameGenChoice CurrentFg() {
            if (recommendation == null || recommendation.FrameGenChoices.Count == 0) return null;
            int idx = optFgBox.SelectedIndex;
            if (idx < 0 || idx >= recommendation.FrameGenChoices.Count) idx = 0;
            return recommendation.FrameGenChoices[idx];
        }

        WizardSelection CurrentWizardSelection() {
            var p = CurrentPreset();
            var fg = CurrentFg();
            if (p == null || fg == null || detectedHw == null) return null;
            return new WizardSelection {
                Preset = p,
                FrameGen = fg,
                EnableRayReconstruction = optRrToggle.Checked && p.RayTracing && detectedHw.SupportsDlss,
                EnableDeveloperMode = !detectedHw.DeveloperModeEnabled,
                RefreshHz = HardwareAdvisor.RecommendedRefresh(detectedHw),
                MaxFpsLimit = "Off"
            };
        }

        // ------------------------------------------------------------ folder & extras logic

        void Prefill() {
            string install = Engine.RememberedInstall();
            string g = install != null ? Engine.GameOfInstall(install) : null;
            g = g ?? Engine.RememberedGame();
            if (g == null) {
                for (string dir = Path.GetDirectoryName(payload.Folder); dir != null; dir = Path.GetDirectoryName(dir)) {
                    if (Engine.IsGame(dir)) { g = dir; break; }
                    string sibling = null;
                    try { sibling = Directory.GetDirectories(dir).FirstOrDefault(Engine.IsGame); }
                    catch (Exception e) when (e is IOException || e is UnauthorizedAccessException) { }
                    if (sibling != null) { g = sibling; break; }
                    if (Path.GetPathRoot(dir) == dir) break;
                }
            }
            game.Box.Text = g ?? "";
            target.Box.Text = install ?? Engine.DefaultTarget(g);
        }

        string lastDefault;
        void GameChanged() {
            string g = game.Box.Text.Trim();
            string suggested = Engine.DefaultTarget(g);
            if (target.Box.Text.Trim().Length == 0 || Engine.Same(target.Box.Text.Trim(), lastDefault)) target.Box.Text = suggested;
            lastDefault = suggested;
            Validate();
        }

        new bool Validate() {
            string g = game.Box.Text.Trim(), t = target.Box.Text.Trim();
            bool gameOk = Engine.IsGame(g);
            game.Note = g.Length == 0 ? "The folder that holds " + Engine.GameName + "."
                : gameOk ? "✓ Found " + Engine.GameName : "No " + Engine.GameName + " in this folder.";
            game.NoteColor = g.Length == 0 ? Theme.Muted : gameOk ? Theme.Good : Theme.Danger;
            string problem = gameOk ? Engine.CheckTarget(t, g, payload) : null;
            if (!gameOk) { target.Note = "Choose the game folder first."; target.NoteColor = Theme.Muted; }
            else if (problem != null) { target.Note = problem; target.NoteColor = Theme.Danger; }
            else if (Engine.IsInstall(t)) {
                string v = Engine.VersionOf(t);
                bool newer = v.Length > 0 && Newer(v, payload.Version);
                target.Note = (newer ? "⚠ Replaces a newer Liveleek (" + v + "). " : "✓ Updates Liveleek " + (v.Length > 0 ? v : "") + ". ") + "Settings, saves and caches stay.";
                target.NoteColor = newer ? Theme.Danger : Theme.Good;
            } else { target.Note = "A new install. The folder is made if needed."; target.NoteColor = Theme.Muted; }
            game.Invalidate(); target.Invalidate();
            bool ok = gameOk && problem == null;
            if (step == 1) next.Enabled = ok;
            return ok;
        }

        static bool Newer(string a, string b) {
            int[] x = Numbers(a), y = Numbers(b);
            for (int i = 0; i < Math.Max(x.Length, y.Length); i++) {
                int p = i < x.Length ? x[i] : 0, q = i < y.Length ? y[i] : 0;
                if (p != q) return p > q;
            }
            return false;
        }
        internal static int[] Numbers(string v) {
            var list = new List<int>();
            foreach (string part in (v ?? "").Split('.')) { if (!int.TryParse(part, out int n)) break; list.Add(n); }
            return list.ToArray();
        }

        void Pick(PathField field, string caption) {
            string picked = Native.PickFolder(Handle, caption, field.Box.Text.Trim());
            if (picked != null) field.Box.Text = picked;
        }

        void MakeCards() {
            foreach (var c in cards) { places.Remove(c); Controls.Remove(c); c.Dispose(); }
            cards.Clear();
            string t = target.Box.Text.Trim();
            try { t = t.Length > 0 ? Path.GetFullPath(t) : null; } catch (Exception e) when (e is ArgumentException || e is NotSupportedException || e is IOException) { t = null; }
            var wizard = optApplyToggle.Checked ? CurrentWizardSelection() : null;
            catalog = Engine.Catalog(payload, t, wizard);
            int y = BodyTop + 8;
            foreach (var item in catalog) {
                var card = new ComponentCard(item);
                card.Switch.Changed += (s, e) => Total();
                Add(-1, card, Left0, y, ContentWidth, 62);
                card.Bounds = Dpi.Px(Left0, y, ContentWidth, 62); card.BringToFront();
                cards.Add(card);
                y += 68;
            }
        }

        void Total() {
            if (catalog == null) return;
            long bytes = catalog.Where(c => c.Selected && c.Present == null).Sum(c => c.Size);
            extrasTotal.Text = bytes == 0 ? "Nothing to download." : "About " + ComponentCard.Mb(bytes) + " to download.";
        }

        async void Run() {
            installing = true;
            cancel = new CancellationTokenSource();
            var plan = new InstallPlan {
                Game = game.Box.Text.Trim(), Target = Path.GetFullPath(target.Box.Text.Trim()),
                Desktop = desktop.Checked, StartMenu = startMenu.Checked,
                ApplyWizardSettings = optApplyToggle.Checked,
                Hardware = detectedHw,
                Wizard = optApplyToggle.Checked ? CurrentWizardSelection() : null,
                Downloads = catalog.Where(c => c.Selected && c.Present == null).ToList()
            };
            var progress = new Progress<(double, string)>(p => {
                meter.Value = p.Item1;
                status.Text = p.Item2;
            });
            Engine.Report report = null;
            string failure = null;
            try {
                report = await Task.Run(() => Engine.Install(plan, payload, (f, line) => ((IProgress<(double, string)>)progress).Report((f, line)), cancel.Token));
            } catch (OperationCanceledException) {
                failure = "Stopped. Files copied so far are in the install folder; run Setup again to finish.";
            } catch (UnauthorizedAccessException) {
                failure = "Windows refused to write to " + plan.Target + ". Choose a folder you own, or run Setup as administrator.";
            } catch (Exception e) {
                failure = e.GetBaseException().Message;
            }
            Ended(plan, report, failure);
        }

        void Ended(InstallPlan plan, Engine.Report report, string failure) {
            installing = false;
            finished = true;
            installedTo = plan.Target;
            back.Visible = false;
            if (failure != null) {
                title.Text = "Setup did not finish";
                status.Text = failure; status.Color = Theme.Danger;
                next.Text = "Close"; next.Enabled = true;
                installedTo = null;
                return;
            }
            meter.Value = 1;
            title.Text = report.Updated ? "Liveleek is updated" : "Liveleek is ready";
            status.Text = report.Updated
                ? "Updated" + (string.IsNullOrEmpty(report.Previous) ? "" : " from " + report.Previous) + " to " + payload.Version + "."
                : "Installed " + payload.Version + (plan.ApplyWizardSettings && plan.Wizard?.Preset != null ? " with " + plan.Wizard.Preset.Title + " preset." : ".");
            status.Color = Theme.Text;
            var lines = new List<string> { report.Copied + " files copied, " + report.Kept + " already current." };
            if (plan.ApplyWizardSettings && plan.Wizard?.Preset != null)
                lines.Add("Applied Hardware Wizard preset: " + plan.Wizard.Preset.Title + " (" + HardwareAdvisor.DisplayedFpsText(plan.Wizard.Preset, plan.Wizard.FrameGen, detectedHw?.ScreenRefreshHz ?? 60) + ").");
            if (report.PlayerKept > 0) lines.Add(report.PlayerKept + " of your own files (settings, controls, DLLs) were left as they are.");
            if (report.Moved > 0) lines.Add(report.Moved + " files an older version left were moved to the backup.");
            if (report.BackupFolder != null) lines.Add("Replaced files are kept in " + report.BackupFolder);
            foreach (var w in report.Warnings) lines.Add("⚠ " + w);
            if (report.Warnings.Count > 0) lines.Add("Run Setup again to retry the extras that did not install.");
            details.Text = string.Join("\n", lines);
            details.Color = report.Warnings.Count > 0 ? Theme.Danger : Theme.Muted;
            next.Text = "Open Liveleek"; next.Enabled = true;
            Invalidate();
        }

        /// What does not fit its place on the page that is open: text cut off, controls over each other or outside.
        internal List<string> Misfits() {
            var bad = new List<string>();
            var seen = Controls.Cast<Control>().Where(c => c.Visible).ToList();
            foreach (var c in seen) {
                string name = c.GetType().Name + " \"" + (c.Text.Length > 40 ? c.Text.Substring(0, 40) : c.Text) + "\"";
                if (!ClientRectangle.Contains(c.Bounds)) bad.Add(name + " outside the window");
                foreach (var other in seen)
                    if (other != c && seen.IndexOf(other) > seen.IndexOf(c)) {
                        var both = Rectangle.Intersect(c.Bounds, other.Bounds);
                        if (both.Width > 1 && both.Height > 1 && c.Text.Length + other.Text.Length > 0) bad.Add(name + " over \"" + other.Text + "\" (" + other.GetType().Name + ")");
                    }
                if (c is Words w && w.Text.Length > 0) {
                    var needs = w.Needed();
                    if (needs.Height > w.Height + 1 || !w.SingleLine && needs.Width > w.Width + 1) bad.Add(name + " needs " + needs + ", has " + w.Size);
                    if (w.SingleLine && w != subtitle && needs.Width > w.Width) bad.Add(name + " is cut off");
                    if (w == subtitle && step != 4 && needs.Width > w.Width) bad.Add(name + " is cut off");
                }
                if (c is GlowButton b && TextRenderer.MeasureText(b.Text, b.Font).Width > b.Width - Dpi.Px(6)) bad.Add(name + " wider than its button");
                if (c is GlowButton h && TextRenderer.MeasureText(h.Text, h.Font).Height > h.Height) bad.Add(name + " higher than its button");
                if (c is ComboBox box) using (var g = box.CreateGraphics())
                    foreach (var item in box.Items) if (TextRenderer.MeasureText(g, item.ToString(), box.Font).Width > box.Width - Dpi.Px(18)) bad.Add("list: " + item);
                if (c is PathField p) {
                    if (p.Browse.Bottom > p.Height || p.Box.Bottom > p.Browse.Bottom + 1) bad.Add(p.Caption + ": the box is too low");
                    using (var f = Theme.Font(8.75f)) if (TextRenderer.MeasureText(p.Note ?? "", f).Width > p.Width) bad.Add("note cut off: " + p.Note);
                }
                if (c is ComponentCard card) foreach (string text in card.CutOff()) bad.Add("card: " + text);
            }
            return bad;
        }

        /// Every step, with the longest things it can say, at one scale. Nothing is installed or downloaded.
        internal static List<string> Check(Payload payload, float scale, HardwareSnapshot[] cards, string folder) {
            var bad = new List<string>();
            foreach (var hw in cards) using (var form = new SetupForm(payload, scale)) {
                form.detectedHw = hw;
                form.PopulateOptimizeFromSnapshot(hw);
                form.Location = new Point(-9000, -9000);
                form.ShowInTaskbar = false;
                form.Show();
                Application.DoEvents();
                Action<string> look = what => {
                    form.Refresh(); Application.DoEvents();
                    foreach (string one in form.Misfits()) bad.Add((int)(scale * 100) + " %, " + what + ": " + one);
                    if (folder != null) form.Picture(Path.Combine(folder, (int)(scale * 100) + "-" + Array.IndexOf(cards, hw) + "-" + what + ".png"));
                };
                form.Go(0); look("0 welcome");
                form.Go(1); look("1 folders");
                form.game.Note = "✓ Found " + Engine.GameName; form.target.Note = "⚠ Replaces a newer Liveleek (1.3.59.99.kangaroo). Settings, saves and caches stay."; look("1 folders found");
                form.Go(2);
                for (int p = 0; p < form.optPresetBox.Items.Count; p++) for (int f = 0; f < form.optFgBox.Items.Count; f++) {
                    form.optPresetBox.SelectedIndex = p; form.optFgBox.SelectedIndex = f;
                    if (p + f == 0) look("2 optimize");
                    else foreach (string one in form.Misfits()) bad.Add((int)(scale * 100) + " %, 2 optimize " + p + "/" + f + ": " + one);
                }
                form.Go(3); look("3 extras");
                form.Go(4); form.meter.Value = 0.62; form.status.Text = "Downloading NVIDIA DLSS Super Resolution… 34 of 56 MB"; look("4 installing");
                var plan = new InstallPlan { Game = @"D:\Games\Some long folder name\Game", Target = @"D:\Games\Some long folder name\Game\Liveleek", ApplyWizardSettings = true, Hardware = hw, Wizard = form.CurrentWizardSelection() };
                var report = new Engine.Report { Updated = true, Copied = 1204, Kept = 900, PlayerKept = 12, Moved = 34, BackupFolder = plan.Target + @"\liveleek-update-backup-20261225-051600" };
                form.Ended(plan, report, null); look("5 finished");
                form.finished = false; form.Ended(plan, null, "Windows refused to write to " + plan.Target + ". Choose a folder you own, or run Setup as administrator."); look("6 failed");
                form.Hide();
            }
            return bad;
        }

        void Picture(string file) {
            Directory.CreateDirectory(Path.GetDirectoryName(file));
            using (var image = new Bitmap(ClientSize.Width, ClientSize.Height))
            using (var g = Graphics.FromImage(image)) {
                IntPtr dc = g.GetHdc();
                try { PrintWindow(Handle, dc, 3); } finally { g.ReleaseHdc(dc); }
                image.Save(file, System.Drawing.Imaging.ImageFormat.Png);
            }
        }

        /// The window as it really opens on this screen.
        internal void Preview(string folder) {
            Location = new Point(-9000, -9000);
            ShowInTaskbar = false;
            Show();
            for (int i = 0; i < steps.Length; i++) {
                Go(i);
                if (i == 4) {
                    meter.Value = 0.62; status.Text = "Downloading NVIDIA DLSS Super Resolution… 34 of 56 MB";
                    details.Text = "1204 files copied, 0 already current.";
                }
                Refresh();
                for (int k = 0; k < 10; k++) { Application.DoEvents(); System.Threading.Thread.Sleep(30); }
                Picture(Path.Combine(folder, "step" + i + ".png"));
            }
            Hide();
        }
        [System.Runtime.InteropServices.DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);

        void Finish() {
            if (installedTo != null) {
                try { Process.Start(new ProcessStartInfo(Path.Combine(installedTo, "Liveleek.exe")) { WorkingDirectory = installedTo, UseShellExecute = true })?.Dispose(); }
                catch (Exception e) { MessageBox.Show(this, e.Message, "Liveleek Setup", MessageBoxButtons.OK, MessageBoxIcon.Warning); return; }
            }
            Close();
        }
    }
}
