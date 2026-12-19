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
    /// and four steps: welcome, folders, extras, install.
    ///
    /// Setup 2.0 stands on its own: when it opens it asks GitHub for the latest release and
    /// downloads that release's FULL ZIP when the player installs. When GitHub cannot be reached
    /// the player can load a release file (Releases: "liveleek-release.json") naming mirrors and
    /// the ZIP's SHA-256. A Liveleek folder beside Setup (the FULL ZIP's layout, as Setup 1.x
    /// needed) is still used offline, or when it is as new as GitHub's.
    internal sealed class SetupForm : Form {
        const int Left0 = 56, ContentWidth = 600, BodyTop = 222;
        /// The Liveleek folder beside Setup, or null (Setup downloaded on its own).
        readonly Payload local;
        /// Where Setup looks for the game when nothing is remembered: its own folder and up.
        readonly string setupFolder;
        /// The release to download, or null to install `local`.
        ReleaseInfo release;
        /// Whether the release check is done and something can be installed.
        bool sourceReady;
        readonly string[] steps = { "Welcome", "Folders", "Optimize", "Extras", "Install" };
        int step;
        readonly List<Control>[] pages = { new List<Control>(), new List<Control>(), new List<Control>(), new List<Control>(), new List<Control>() };
        readonly GlowButton next = new GlowButton("Next", true), back = new GlowButton("Back", false);
        readonly GlowButton releaseFile = new GlowButton("Use a release file…", false) { Size = new Size(200, 38) };
        readonly Painted close = new Painted(), minimize = new Painted();
        readonly PathField game = new PathField("Game folder"), target = new PathField("Install Liveleek in");
        readonly Toggle desktop = new Toggle { Checked = true }, startMenu = new Toggle { Checked = true };
        readonly Toggle ownCopy = new Toggle(), terms = new Toggle();
        readonly Words title = new Words("", 22, true, Theme.Text), subtitle = new Words("", 10.5f);
        readonly Words welcome = new Words(""), source = new Words("", 9.5f, false, Theme.Text), status = new Words("", 10, false, Theme.Text), details = new Words("", 9);
        readonly Words ownCopyText = new Words("", 9.5f, true, Theme.Text), termsText = new Words("", 9.5f, true, Theme.Text);
        readonly Link webviewTerms = new Link("WebView2 Runtime license terms", Engine.WebView2Terms);
        readonly Link vcTerms = new Link("Visual C++ Runtime license terms", Engine.VcRuntimeTerms);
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
        readonly ComboBox optPresetBox = new ComboBox {
            DropDownStyle = ComboBoxStyle.DropDownList, FlatStyle = FlatStyle.Flat,
            BackColor = Theme.Input, ForeColor = Theme.Text, Font = Theme.Font(9.5f)
        };
        readonly Words optPresetDetail = new Words("", 8.5f, false, Theme.Muted);
        readonly Words optFgCaption = new Words("Frame Generation (multiplies smoothness on top of base FPS):", 9f, true, Theme.Text);
        readonly ComboBox optFgBox = new ComboBox {
            DropDownStyle = ComboBoxStyle.DropDownList, FlatStyle = FlatStyle.Flat,
            BackColor = Theme.Input, ForeColor = Theme.Text, Font = Theme.Font(9.5f)
        };
        readonly Words optFgDetail = new Words("", 8.5f, false, Theme.Cyan);
        readonly Words optDevStatus = new Words("", 8.5f, false, Theme.Muted);
        readonly GlowButton optDevButton = new GlowButton("Enable Dev Mode", false) { Size = new Size(156, 34) };
        readonly Toggle optRrToggle = new Toggle { Checked = false };
        readonly Words optRrLabel = new Words("DLSS Ray Reconstruction (downloads nvngx_dlssd.dll)", 8.75f, false, Theme.Text);
        HardwareSnapshot detectedHw;
        WizardRecommendation recommendation;
        bool optInitializedForTarget;
        string optLastTarget;
        List<Component> catalog;
        CancellationTokenSource cancel;
        bool installing, finished;
        /// Rendering design previews: no release check, nothing installed.
        bool previewing;
        string installedTo;

        /// The version Setup installs: the release's, else the folder beside it.
        string Version => release?.Version ?? local?.Version ?? "";

        public SetupForm(Payload local, string setupFolder) {
            this.local = local;
            this.setupFolder = setupFolder;
            Text = "Liveleek Setup";
            FormBorderStyle = FormBorderStyle.None;
            StartPosition = FormStartPosition.CenterScreen;
            AutoScaleMode = AutoScaleMode.Dpi;
            // 800 tall: six extras cards and the required runtimes' terms under them.
            ClientSize = new Size(1080, 800);
            BackColor = Theme.Base; ForeColor = Theme.Text;
            Font = Theme.Font(10);
            DoubleBuffered = true;
            Icon = Theme.AppIcon;
            KeyPreview = true;

            Add(-1, title, Left0, 148, ContentWidth, 54);
            Add(-1, subtitle, Left0 + 1, 200, ContentWidth, 28);
            subtitle.SingleLine = true;

            // Welcome: what Setup does, which release it installs, and the player's own copy.
            Add(0, welcome, Left0, BodyTop + 16, ContentWidth, 168);
            Add(0, source, Left0, BodyTop + 196, ContentWidth, 68);
            Add(0, releaseFile, Left0, BodyTop + 272, 200, 38);
            Add(0, ownCopy, Left0, BodyTop + 348, 46, 26);
            Add(0, ownCopyText, Left0 + 60, BodyTop + 330, ContentWidth - 60, 92);
            ownCopyText.Text =
                "I will use my own rip of the game, made from a copy I own.\n" +
                "Liveleek does not include, download or link to the game's files, and is not for pirated copies.";
            ownCopy.Changed += (s, e) => { if (step == 0) next.Enabled = CanStart(); };
            ownCopyText.Click += (s, e) => ownCopy.Checked = !ownCopy.Checked;
            releaseFile.Click += (s, e) => LoadReleaseFile();

            // Folders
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
            int oy = BodyTop + 6;
            Add(2, optHardware, Left0, oy, ContentWidth, 34); oy += 36;
            Add(2, optCapability, Left0, oy, ContentWidth, 24); oy += 26;
            Add(2, optWarning, Left0, oy, ContentWidth, 62); oy += 66;
            Add(2, optApplyToggle, Left0, oy, 46, 26);
            Add(2, optApplyLabel, Left0 + 58, oy + 3, ContentWidth - 58, 24); oy += 36;
            Add(2, optPresetCaption, Left0, oy, ContentWidth, 20); oy += 22;
            Add(2, optPresetBox, Left0, oy, ContentWidth, 28); oy += 32;
            Add(2, optPresetDetail, Left0, oy, ContentWidth, 40); oy += 44;
            Add(2, optFgCaption, Left0, oy, ContentWidth, 20); oy += 22;
            Add(2, optFgBox, Left0, oy, ContentWidth, 28); oy += 32;
            Add(2, optFgDetail, Left0, oy, ContentWidth, 26); oy += 30;
            Add(2, optRrToggle, Left0, oy, 46, 26);
            Add(2, optRrLabel, Left0 + 58, oy + 3, ContentWidth - 58, 24); oy += 34;
            Add(2, optDevStatus, Left0, oy + 4, ContentWidth - 168, 38);
            Add(2, optDevButton, Left0 + ContentWidth - 156, oy + 2, 156, 34);

            optApplyToggle.Changed += (s, e) => UpdateOptimizeControls();
            optApplyLabel.Click += (s, e) => optApplyToggle.Checked = !optApplyToggle.Checked;
            optPresetBox.SelectedIndexChanged += (s, e) => UpdateOptimizeReadout();
            optFgBox.SelectedIndexChanged += (s, e) => UpdateOptimizeReadout();
            optDevButton.Click += (s, e) => EnableDeveloperModeClicked();

            // 3: Extras: cards are made when the page opens (they depend on the install folder);
            // under them, the required runtimes' terms when Setup is about to install one.
            Add(3, terms, Left0, BodyTop + 362, 46, 26);
            Add(3, termsText, Left0 + 60, BodyTop + 358, ContentWidth - 60, 40);
            Add(3, webviewTerms, Left0 + 60, BodyTop + 398, 250, 22);
            Add(3, vcTerms, Left0 + 320, BodyTop + 398, 260, 22);
            terms.Changed += (s, e) => { if (step == 3) next.Enabled = CanInstall(); };
            termsText.Click += (s, e) => terms.Checked = !terms.Checked;
            Add(3, extrasTotal, Left0, 732, 300, 22);

            // 4: Install
            Add(4, status, Left0, BodyTop + 24, ContentWidth, 48);
            Add(4, meter, Left0, BodyTop + 80, ContentWidth, 10);
            Add(4, details, Left0, BodyTop + 104, ContentWidth, 380);

            Add(-1, back, Left0 + ContentWidth - 150 - 12 - 120, 720, 120, 42);
            Add(-1, next, Left0 + ContentWidth - 150, 720, 150, 42);
            back.Click += (s, e) => Go(step - 1);
            next.Click += (s, e) => Next();

            foreach (var (button, glyph) in new[] { (close, "✕"), (minimize, "—") }) {
                button.Size = new Size(46, 34); button.Cursor = Cursors.Hand; button.Text = glyph;
                bool hot = false;
                button.MouseEnter += (s, e) => { hot = true; button.Invalidate(); };
                button.MouseLeave += (s, e) => { hot = false; button.Invalidate(); };
                var b = button;
                button.Paint += (s, e) => {
                    Theme.Smooth(e.Graphics);
                    if (hot) using (var fill = new SolidBrush(b == close ? Color.FromArgb(200, 180, 40, 90) : Color.FromArgb(120, Theme.Card2))) e.Graphics.FillRectangle(fill, b.ClientRectangle);
                    using (var f = Theme.Font(10)) TextRenderer.DrawText(e.Graphics, b.Text, f, b.ClientRectangle, Theme.Text, TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter);
                };
                Controls.Add(button);
            }
            close.Location = new Point(ClientSize.Width - 46, 0);
            minimize.Location = new Point(ClientSize.Width - 92, 0);
            close.Click += (s, e) => Close();
            minimize.Click += (s, e) => WindowState = FormWindowState.Minimized;

            Prefill();
            Go(0);
        }

        void Add(int page, Control c, int x, int y, int w, int h) {
            c.Bounds = new Rectangle(x, y, w, h);
            Controls.Add(c);
            if (page >= 0) pages[page].Add(c);
        }

        protected override void OnShown(EventArgs e) {
            base.OnShown(e);
            if (!previewing) CheckRelease();
        }

        // ------------------------------------------------------------ the release

        /// Asks GitHub for the latest release (Setup's first job), then says what Setup will
        /// install: GitHub's release, the folder beside Setup, or, with neither, asks for a
        /// release file.
        async void CheckRelease() {
            sourceReady = false;
            source.Text = "Checking GitHub for the latest Liveleek release…";
            source.Color = Theme.Muted;
            if (step == 0) next.Enabled = false;
            ReleaseInfo latest = null;
            string failure = null;
            try { latest = await Task.Run(() => Releases.Latest(TimeSpan.FromSeconds(15))); }
            catch (Exception e) { failure = e.GetBaseException().Message; }
            if (IsDisposed) return;
            if (latest != null && local != null && !Newer(latest.Version, local.Version)) latest = null; // the folder beside Setup is as new
            if (latest != null) {
                Use(latest);
            } else if (local != null) {
                release = null;
                sourceReady = true;
                source.Text = "Installs Liveleek " + local.Version + " from the Liveleek folder beside Setup" +
                    (failure != null ? ".\nGitHub could not be reached (" + failure + "), so nothing newer was looked for." : ", the latest release.");
                source.Color = failure != null ? Theme.Muted : Theme.Good;
            } else {
                release = null;
                source.Text = "GitHub could not be reached: " + failure + "\n" +
                    "To install from another source, use a Liveleek release file (.json) from the Liveleek developer.";
                source.Color = Theme.Danger;
            }
            Go(step);
        }

        void Use(ReleaseInfo chosen) {
            release = chosen;
            sourceReady = true;
            source.Text = "Installs Liveleek " + chosen.Version + " · " + ComponentCard.Mb(chosen.Size) + " download from " +
                (chosen.FromFile ? string.Join(", ", chosen.Hosts) + "\n(release file " + chosen.Origin + ", signed by " + chosen.Signer + ")" : chosen.Origin) +
                "\nChecked against its published SHA-256 before anything is installed.";
            source.Color = chosen.FromFile ? Theme.Text : Theme.Good;
        }

        /// The fallback when GitHub is down: a release file naming mirrors and the ZIP's SHA-256.
        void LoadReleaseFile() {
            string path;
            using (var picker = new OpenFileDialog { Title = "Choose a Liveleek release file", Filter = "Liveleek release file (*.json)|*.json|All files (*.*)|*.*", CheckFileExists = true }) {
                if (picker.ShowDialog(this) != DialogResult.OK) return;
                path = picker.FileName;
            }
            ReleaseInfo loaded;
            try { loaded = Releases.ReadReleaseFile(path); }
            catch (Exception e) {
                MessageBox.Show(this, "That release file cannot be used.\n\n" + e.GetBaseException().Message, "Liveleek Setup", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                return;
            }
            string ask = "Signed by " + loaded.Signer + (loaded.Published.Length > 0 ? " · published " + loaded.Published : "") + "\n\n" +
                "Installs Liveleek " + loaded.Version + " (" + ComponentCard.Mb(loaded.Size) + "), downloaded from:\n\n  " +
                string.Join("\n  ", loaded.Hosts) +
                "\n\nThe download is installed only if it matches the signed SHA-256.\n\nUse this release file?";
            if (MessageBox.Show(this, ask, "Liveleek Setup", MessageBoxButtons.YesNo, MessageBoxIcon.Question) != DialogResult.Yes) return;
            Use(loaded);
            Go(step);
        }

        // ------------------------------------------------------------ backdrop

        protected override void OnPaintBackground(PaintEventArgs e) {
            var g = e.Graphics; Theme.Smooth(g);
            var all = ClientRectangle;
            Theme.Cover(g, Theme.Skyline, all, 0.85f);
            // Darken the left for the content; the city stays bright on the right.
            using (var shade = new LinearGradientBrush(all, Color.FromArgb(248, Theme.Base), Color.FromArgb(0, Theme.Base), LinearGradientMode.Horizontal)) {
                var blend = new ColorBlend {
                    Colors = new[] { Color.FromArgb(250, Theme.Base), Color.FromArgb(242, Theme.Base), Color.FromArgb(150, Theme.Base), Color.FromArgb(20, Theme.Base) },
                    Positions = new[] { 0f, 0.58f, 0.76f, 1f }
                };
                shade.InterpolationColors = blend;
                g.FillRectangle(shade, all);
            }
            using (var top = new LinearGradientBrush(new Rectangle(0, 0, all.Width, 120), Color.FromArgb(160, Theme.Base), Color.FromArgb(0, Theme.Base), LinearGradientMode.Vertical))
                g.FillRectangle(top, 0, 0, all.Width, 120);
            // Logo and wordmark.
            var logo = Theme.Logo;
            g.DrawImage(logo, new Rectangle(Left0, 34, (int)(logo.Width * 64f / logo.Height), 64));
            int x = Left0 + (int)(logo.Width * 64f / logo.Height) + 18;
            using (var word = new Font("Segoe UI Black", 24, FontStyle.Bold))
            using (var brush = new LinearGradientBrush(new Rectangle(x, 38, 260, 40), Theme.Cyan, Theme.Violet, LinearGradientMode.Horizontal))
                g.DrawString("LIVELEEK", word, brush, x - 4, 34);
            using (var f = Theme.Semibold(9.5f))
                TextRenderer.DrawText(g, "SETUP " + SetupVersion + (Version.Length > 0 ? "  ·  " + Version : ""), f, new Point(x, 78), Theme.Muted, TextFormatFlags.NoPrefix);
            // Steps.
            int sx = Left0, sy = 120;
            for (int i = 0; i < steps.Length; i++) {
                bool now = i == step, done = i < step;
                using (var f = now ? Theme.Semibold(9.5f) : Theme.Font(9.5f)) {
                    var size = TextRenderer.MeasureText(steps[i], f);
                    var pill = new RectangleF(sx, sy, size.Width + 30, 26);
                    using (var path = Theme.Round(pill, 13)) {
                        if (now) using (var fill = new LinearGradientBrush(pill, Color.FromArgb(90, Theme.Violet), Color.FromArgb(60, Theme.Purple), LinearGradientMode.Horizontal)) g.FillPath(fill, path);
                        using (var pen = new Pen(now ? Theme.Violet : done ? Color.FromArgb(120, Theme.Cyan) : Theme.Line)) g.DrawPath(pen, path);
                    }
                    TextRenderer.DrawText(g, (done ? "✓ " : "") + steps[i], f, Rectangle.Round(pill), now ? Theme.Text : done ? Theme.Cyan : Theme.Muted,
                        TextFormatFlags.HorizontalCenter | TextFormatFlags.VerticalCenter | TextFormatFlags.NoPrefix);
                    sx += (int)pill.Width + 10;
                }
            }
            using (var pen = new Pen(Color.FromArgb(70, Theme.Violet))) g.DrawRectangle(pen, 0, 0, all.Width - 1, all.Height - 1);
        }

        /// Setup's own version (Installer.csproj), shown so a player can tell an old Setup.
        static string SetupVersion {
            get { var v = typeof(SetupForm).Assembly.GetName().Version; return v == null ? "" : v.Major + "." + v.Minor; }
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

        bool CanStart() { return sourceReady && ownCopy.Checked; }

        /// The required runtimes' terms are accepted, or there are none to install.
        bool CanInstall() { return catalog == null || Engine.RequiredToInstall(catalog).Count == 0 || terms.Checked; }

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
                    // One Setup remembers, or one from before Setup existed in the folder it suggests.
                    var existing = Engine.RememberedInstall() ?? (Engine.IsInstall(target.Box.Text.Trim()) ? target.Box.Text.Trim() : null);
                    title.Text = existing != null ? "Update Liveleek" : "Welcome to Liveleek";
                    subtitle.Text = Version.Length > 0 ? "Version " + Version : "Finding the latest release…";
                    welcome.Text =
                        "Setup downloads Liveleek, detects your GPU, CPU and RAM to suggest optimized settings for your target framerate, " +
                        "and installs Microsoft's WebView2 and Visual C++ runtimes plus optional NVIDIA DLSS files and controller support.\n\n" +
                        (existing != null
                            ? "Liveleek " + Engine.VersionOf(existing) + " is installed in " + existing + ". Setup updates it in place: your settings, saves, caches, controls and DLLs stay unless you opt into re-optimizing."
                            : "If Liveleek is already in the folder you choose, Setup updates it in place and keeps your settings, saves and caches.");
                    // The release file is there whenever GitHub's release is not in use.
                    releaseFile.Visible = release == null || release.FromFile;
                    releaseFile.Primary = !sourceReady && source.Text.StartsWith("GitHub could not", StringComparison.Ordinal);
                    releaseFile.Invalidate();
                    next.Text = "Get started";
                    next.Enabled = CanStart();
                    break;
                case 1:
                    title.Text = "Where is your game?";
                    subtitle.Text = "Liveleek goes in a folder of its own next to the game's files.";
                    next.Text = "Next";
                    Validate();
                    break;
                case 2:
                    title.Text = "Hardware Optimization";
                    subtitle.Text = "Hypothetical base FPS estimates (without FG) until real benchmarks are added.";
                    next.Text = "Next";
                    next.Enabled = true;
                    break;
                case 3:
                    title.Text = "Extras";
                    subtitle.Text = "Pre-selected for your chosen preset · fetched from their makers and verified.";
                    next.Text = Engine.IsInstall(target.Box.Text.Trim()) ? "Update" : "Install";
                    // The required runtimes' terms, only when Setup will install one of them.
                    var required = Engine.RequiredToInstall(catalog);
                    bool ask = required.Count > 0;
                    terms.Visible = termsText.Visible = ask;
                    webviewTerms.Visible = ask && required.Any(c => c.Id == "webview2");
                    vcTerms.Visible = ask && required.Any(c => c.Id == "vcredist");
                    if (!webviewTerms.Visible) vcTerms.Left = webviewTerms.Left; else vcTerms.Left = Left0 + 320;
                    termsText.Text = "I accept Microsoft's license terms for " + string.Join(" and ", required.Select(c => c.Title)) + ", which Liveleek needs to run.";
                    next.Enabled = CanInstall();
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
            if (step == 0) { if (CanStart()) Go(1); }
            else if (step == 1) { if (Validate()) Go(2); }
            else if (step == 2) Go(3);
            else if (step == 3) { if (CanInstall()) { Go(4); Run(); } }
        }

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
                if (local != null) {
                    Task.Run(() => Engine.DetectHardware(local)).ContinueWith(task => {
                        if (IsDisposed || task.IsFaulted || task.Result == null) return;
                        BeginInvoke(new Action(() => {
                            if (IsDisposed) return;
                            detectedHw = task.Result;
                            PopulateOptimizeFromSnapshot(detectedHw);
                        }));
                    });
                }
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
            bool showRr = step == 2 && detectedHw != null && detectedHw.SupportsDlss;
            optRrToggle.Visible = optRrLabel.Visible = showRr;
            optRrToggle.Enabled = on && showRr && CurrentPreset()?.RayTracing == true;
        }

        void UpdateOptimizeReadout() {
            var p = CurrentPreset();
            var fg = CurrentFg();
            if (p != null) {
                optPresetDetail.Text = p.Description;
                optRrToggle.Enabled = optApplyToggle.Checked && detectedHw != null && detectedHw.SupportsDlss && p.RayTracing;
                if (!p.RayTracing) optRrToggle.Checked = false;
            }
            if (p != null && fg != null && detectedHw != null)
                optFgDetail.Text = HardwareAdvisor.DisplayedFpsText(p, fg, detectedHw.ScreenRefreshHz) + " · " + fg.Note;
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
                if (MessageBox.Show(this, res.Message + "\n\nOpen Windows Developer Settings instead?",
                    "Windows Developer Mode", MessageBoxButtons.YesNo, MessageBoxIcon.Information) == DialogResult.Yes)
                    HardwareAdvisor.OpenDeveloperSettings();
            }
        }

        TargetPreset CurrentPreset() {
            if (recommendation == null || recommendation.Presets.Count == 0) return null;
            int idx = optPresetBox.SelectedIndex;
            return recommendation.Presets[idx >= 0 && idx < recommendation.Presets.Count ? idx : 0];
        }

        FrameGenChoice CurrentFg() {
            if (recommendation == null || recommendation.FrameGenChoices.Count == 0) return null;
            int idx = optFgBox.SelectedIndex;
            return recommendation.FrameGenChoices[idx >= 0 && idx < recommendation.FrameGenChoices.Count ? idx : 0];
        }

        WizardSelection CurrentWizardSelection() {
            var p = CurrentPreset();
            var fg = CurrentFg();
            if (p == null || fg == null || detectedHw == null) return null;
            return new WizardSelection {
                Preset = p, FrameGen = fg,
                EnableRayReconstruction = optRrToggle.Checked && p.RayTracing && detectedHw.SupportsDlss,
                EnableDeveloperMode = !detectedHw.DeveloperModeEnabled,
                RefreshHz = HardwareAdvisor.RecommendedRefresh(detectedHw),
                MaxFpsLimit = "Off"
            };
        }

        void Prefill() {
            string install = Engine.RememberedInstall();
            string g = install != null ? Engine.GameOfInstall(install) : null;
            g = g ?? Engine.RememberedGame();
            if (g == null) {
                // Setup inside or next to the game's folder.
                for (string dir = local != null ? Path.GetDirectoryName(local.Folder) : setupFolder; dir != null; dir = Path.GetDirectoryName(dir)) {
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
            // Follow the game folder until the player picks their own install folder.
            if (target.Box.Text.Trim().Length == 0 || Engine.Same(target.Box.Text.Trim(), lastDefault)) target.Box.Text = suggested;
            lastDefault = suggested;
            Validate();
        }

        new bool Validate() {
            string g = game.Box.Text.Trim(), t = target.Box.Text.Trim();
            bool gameOk = Engine.IsGame(g);
            game.Note = g.Length == 0 ? "The folder that holds your own rip's " + Engine.GameName + "."
                : gameOk ? "✓ Found " + Engine.GameName : "No " + Engine.GameName + " in this folder.";
            game.NoteColor = g.Length == 0 ? Theme.Muted : gameOk ? Theme.Good : Theme.Danger;
            string problem = gameOk ? Engine.CheckTarget(t, g, local) : null;
            if (!gameOk) { target.Note = "Choose the game folder first."; target.NoteColor = Theme.Muted; }
            else if (problem != null) { target.Note = problem; target.NoteColor = Theme.Danger; }
            else if (Engine.IsInstall(t)) {
                string v = Engine.VersionOf(t);
                bool newer = v.Length > 0 && Newer(v, Version);
                target.Note = (newer ? "⚠ Replaces a newer Liveleek (" + v + "). " : "✓ Updates Liveleek " + (v.Length > 0 ? v : "") + ". ") + "Settings, saves and caches stay.";
                target.NoteColor = newer ? Theme.Danger : Theme.Good;
            } else { target.Note = "A new install. The folder is made if needed."; target.NoteColor = Theme.Muted; }
            game.Invalidate(); target.Invalidate();
            bool ok = gameOk && problem == null;
            if (step == 1) next.Enabled = ok;
            return ok;
        }

        internal static bool Newer(string a, string b) {
            int[] x = Numbers(a), y = Numbers(b);
            for (int i = 0; i < Math.Max(x.Length, y.Length); i++) {
                int p = i < x.Length ? x[i] : 0, q = i < y.Length ? y[i] : 0;
                if (p != q) return p > q;
            }
            return false;
        }
        internal static int[] Numbers(string v) {
            var list = new List<int>();
            foreach (string part in (v ?? "").Trim().TrimStart('v', 'V').Split('.')) { if (!int.TryParse(part, out int n)) break; list.Add(n); }
            return list.ToArray();
        }

        void Pick(PathField field, string caption) {
            string picked = Native.PickFolder(Handle, caption, field.Box.Text.Trim());
            if (picked != null) field.Box.Text = picked;
        }

        /// What the catalog knows of the package before it is downloaded: its version (SDL3 and
        /// the VC++ DLLs are looked for once it is unpacked).
        Payload Planned => local != null && release == null ? local : new Payload { Version = Version };

        void MakeCards() {
            foreach (var c in cards) { Controls.Remove(c); c.Dispose(); }
            cards.Clear();
            string t = target.Box.Text.Trim();
            try { t = t.Length > 0 ? Path.GetFullPath(t) : null; } catch (Exception e) when (e is ArgumentException || e is NotSupportedException || e is IOException) { t = null; }
            var wizard = optApplyToggle.Checked ? CurrentWizardSelection() : null;
            catalog = Engine.Catalog(Planned, t, wizard);
            // The offline preview shows a PC without the required runtimes, to check their terms.
            if (previewing && release == null)
                foreach (var c in catalog.Where(c => c.Required)) { c.Present = null; c.Selected = true; }
            int y = BodyTop + 8;
            foreach (var item in catalog) {
                var card = new ComponentCard(item) { Bounds = new Rectangle(Left0, y, ContentWidth, 62) };
                card.Switch.Changed += (s, e) => Total();
                Controls.Add(card); card.BringToFront();
                cards.Add(card);
                y += 68;
            }
            // The terms sit under the last card.
            int below = y + 4;
            terms.Top = below + 4; termsText.Top = below; webviewTerms.Top = vcTerms.Top = below + 40;
        }

        void Total() {
            if (catalog == null) return;
            long bytes = catalog.Where(c => c.Selected && c.Present == null).Sum(c => c.Size) + (release?.Size ?? 0);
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
            var report1 = (IProgress<(double, string)>)progress;
            Engine.Report report = null;
            string failure = null;
            var chosen = release;
            string temp = Path.Combine(Path.GetTempPath(), "Liveleek-Setup-" + Guid.NewGuid().ToString("N"));
            try {
                report = await Task.Run(() => {
                    var payload = local;
                    double share = 0;
                    if (chosen != null) {
                        // The release first: nothing is installed unless its ZIP checks out.
                        share = 0.45;
                        payload = Releases.Fetch(chosen, temp, (f, line) => report1.Report((f * share, line)), cancel.Token);
                        // The package's own SDL3 is newer than nothing; keep it over the download.
                        if (payload.HasSdl) plan.Downloads.RemoveAll(c => c.Id == "sdl3");
                    }
                    return Engine.Install(plan, payload, (f, line) => report1.Report((share + f * (1 - share), line)), cancel.Token);
                });
            } catch (OperationCanceledException) {
                failure = "Stopped. Files copied so far are in the install folder; run Setup again to finish.";
            } catch (UnauthorizedAccessException) {
                failure = "Windows refused to write to " + plan.Target + ". Choose a folder you own, or run Setup as administrator.";
            } catch (Exception e) {
                failure = e.GetBaseException().Message;
            } finally {
                try { if (Directory.Exists(temp)) Directory.Delete(temp, true); } catch (Exception) { }
            }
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
            bool broken = report.RequiredFailed.Count > 0;
            title.Text = broken ? "Liveleek needs one more thing" : report.Updated ? "Liveleek is updated" : "Liveleek is ready";
            status.Text = broken
                ? "Liveleek " + Version + " is in place, but a runtime it needs did not install. Run Setup again to retry it before you play."
                : report.Updated
                    ? "Updated" + (string.IsNullOrEmpty(report.Previous) ? "" : " from " + report.Previous) + " to " + Version + ". Your settings, saves and caches are untouched."
                    : "Installed " + Version + ". Open Liveleek, pick your profile and press Play.";
            status.Color = broken ? Theme.Danger : Theme.Text;
            var lines = new List<string>();
            foreach (var r in report.RequiredFailed) lines.Add("✕ Required: " + r);
            lines.Add(report.Copied + " files copied, " + report.Kept + " already current.");
            if (report.PlayerKept > 0) lines.Add(report.PlayerKept + " of your own files (settings, controls, DLLs) were left as they are.");
            if (report.Moved > 0) lines.Add(report.Moved + " files an older version left were moved to the backup.");
            if (report.BackupFolder != null) lines.Add("Replaced files are kept in " + report.BackupFolder);
            foreach (var w in report.Warnings) lines.Add("⚠ " + w);
            if (report.Warnings.Count > 0 && !broken) lines.Add("Run Setup again to retry the extras that did not install.");
            details.Text = string.Join("\n", lines);
            details.Color = broken || report.Warnings.Count > 0 ? Theme.Danger : Theme.Muted;
            next.Text = broken ? "Close" : "Open Liveleek"; next.Enabled = true;
            if (broken) installedTo = null;
            Invalidate();
        }

        /// Renders each step (the install step as it looks finished) to `folder` for design checks.
        /// `sample`: the release to show (no network is used).
        internal void Preview(string folder, ReleaseInfo sample) {
            Directory.CreateDirectory(folder);
            StartPosition = FormStartPosition.Manual;
            Location = new Point(-4000, -4000);
            ShowInTaskbar = false;
            previewing = true;
            Show();
            for (int i = 0; i < steps.Length; i++) {
                if (i == 0) {
                    if (sample != null) Use(sample);
                    else {
                        sourceReady = false;
                        source.Text = "GitHub could not be reached: GitHub answered 503 Service Unavailable.\nTo install from another source, use a Liveleek release file (.json) from the Liveleek developer.";
                        source.Color = Theme.Danger;
                    }
                    ownCopy.Checked = true;
                }
                if (i == 3) terms.Checked = false;
                Go(i);
                if (i == 4) {
                    meter.Value = 0.32; status.Text = "Downloading Liveleek " + Version + " from github.com… 28 of 84 MB";
                    details.Text = "";
                }
                Refresh();
                for (int k = 0; k < 10; k++) { Application.DoEvents(); System.Threading.Thread.Sleep(30); }
                using (var image = new Bitmap(ClientSize.Width, ClientSize.Height))
                using (var g = Graphics.FromImage(image)) {
                    IntPtr dc = g.GetHdc();
                    try { PrintWindow(Handle, dc, 3); } finally { g.ReleaseHdc(dc); }
                    image.Save(Path.Combine(folder, "step" + i + (sample == null ? "-offline" : "") + ".png"), System.Drawing.Imaging.ImageFormat.Png);
                }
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
