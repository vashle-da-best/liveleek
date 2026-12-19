using System;
using System.Collections.Generic;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using System.Windows.Forms;
using LiveleekHardware;

namespace Liveleek {
    internal sealed partial class Launcher {
        // Persistent wizard session state across re-renders while on Setup -> Hardware Wizard.
        HardwareSnapshot wizHardware;
        WizardRecommendation wizRec;
        int wizStep; // 0..4
        int wizPresetIndex;
        int wizFgIndex;
        bool wizRayRecon;
        bool wizDevModeRequested;
        bool wizScanning;
        string wizStatusNote;

        Control HardwareWizardView() {
            var root = new Panel { Dock = DockStyle.Fill, BackColor = Theme.Base };
            var container = new Panel { Dock = DockStyle.Fill, AutoScroll = true, BackColor = Theme.Base };
            var card = new DashboardCard { Dock = DockStyle.Top, AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink, Padding = new Padding(1) };
            var rows = Rows();
            Columns(rows);

            if (wizHardware == null && !wizScanning) {
                // Initial fast local detection synchronously (registry + Win32, <5 ms) so the page opens immediately.
                wizHardware = HardwareAdvisor.DetectLocal();
                BuildWizardRecommendation(wizHardware);
                // Refine asynchronously with `larp.exe gpu-caps` (DXGI adapter + ReBAR GPU Upload Heaps) if runtime exists.
                if (File.Exists(install.Runtime)) {
                    wizScanning = true;
                    Task.Run(() => {
                        try { return ReadGpuCaps(); } catch { return null; }
                    }).ContinueWith(t => {
                        wizScanning = false;
                        if (IsDisposed || root.IsDisposed) return;
                        BeginInvoke(new Action(() => {
                            if (t.Result != null && !string.IsNullOrWhiteSpace(t.Result.Adapter)) {
                                wizHardware = HardwareAdvisor.DetectLocal(
                                    t.Result.Adapter, t.Result.VramMiB, t.Result.GpuUpload, t.Result.Bar1MiB ?? 0);
                                BuildWizardRecommendation(wizHardware);
                                if (page == "Setup") RebuildWizardCard(container);
                            }
                        }));
                    });
                }
            }

            PopulateWizardRows(rows, container);
            card.Controls.Add(rows);
            container.Controls.Add(card);
            root.Controls.Add(container);
            return root;
        }

        void BuildWizardRecommendation(HardwareSnapshot hw) {
            wizRec = HardwareAdvisor.Recommend(hw);
            wizPresetIndex = Math.Max(0, wizRec.Presets.FindIndex(p => p.Recommended));
            wizFgIndex = Math.Max(0, wizRec.FrameGenChoices.FindIndex(f => f.Recommended));
            var preset = wizRec.Presets[wizPresetIndex];
            bool hasRrDll = File.Exists(Path.Combine(install.Full(profile.Dlss), "nvngx_dlssd.dll"));
            wizRayRecon = preset.RecommendRayReconstruction && hasRrDll;
            wizDevModeRequested = !hw.DeveloperModeEnabled;
        }

        void RebuildWizardCard(Panel container) {
            if (container == null || container.IsDisposed) return;
            container.SuspendLayout();
            while (container.Controls.Count > 0) container.Controls[0].Dispose();
            var card = new DashboardCard { Dock = DockStyle.Top, AutoSize = true, AutoSizeMode = AutoSizeMode.GrowAndShrink, Padding = new Padding(1) };
            var rows = Rows();
            Columns(rows);
            PopulateWizardRows(rows, container);
            card.Controls.Add(rows);
            container.Controls.Add(card);
            container.ResumeLayout();
        }

        void PopulateWizardRows(TableLayoutPanel rows, Panel container) {
            var hw = wizHardware ?? HardwareAdvisor.DetectLocal();
            var rec = wizRec ?? HardwareAdvisor.Recommend(hw);
            if (wizPresetIndex < 0 || wizPresetIndex >= rec.Presets.Count) wizPresetIndex = 0;
            if (wizFgIndex < 0 || wizFgIndex >= rec.FrameGenChoices.Count) wizFgIndex = 0;
            var preset = rec.Presets[wizPresetIndex];
            var fg = rec.FrameGenChoices[wizFgIndex];

            string[] stepNames = {
                "1. Hardware Detection",
                "2. Target Base FPS (No FG)",
                "3. Frame Generation",
                "4. Windows & Developer Mode",
                "5. Review & Apply"
            };
            var stepBar = new FlowLayoutPanel { Dock = DockStyle.Fill, WrapContents = true, AutoSize = true, Padding = new Padding(0, 4, 0, 4) };
            for (int i = 0; i < stepNames.Length; i++) {
                int idx = i;
                var b = Action(stepNames[i], () => { wizStep = idx; RebuildWizardCard(container); });
                b.TabNavigation = true;
                b.Selected = wizStep == idx;
                b.Font = Theme.Font(8f, true);
                b.MinimumSize = new Size(110, 32);
                b.Margin = new Padding(0, 0, 6, 4);
                stepBar.Controls.Add(b);
            }
            Row(rows, "Wizard step", stepBar);

            if (wizStep == 0) {
                Row(rows, "Detected GPU", WizardInfoLabel(
                    hw.GpuName + "  ·  " + hw.VramMiB + " MiB VRAM  ·  DXR Hardware RT: " + (hw.HasHardwareRt ? "Yes" : "No") +
                    (hw.SupportsHardwareOmm ? "  ·  Hardware OMM: Yes" : "") +
                    (hw.SupportsRebarGpuUpload ? "  ·  Resizable BAR: Active (GPU Upload)" : hw.Bar1MiB > 256 ? "  ·  Resizable BAR: BAR1 " + hw.Bar1MiB + " MiB" : "") +
                    "  (" + hw.DetectionSource + ")"));
                Row(rows, "Detected CPU & RAM", WizardInfoLabel(
                    hw.CpuName + " (" + hw.LogicalCores + " logical cores" + (hw.IsX3dCpu ? ", 3D V-Cache" : "") + ")  ·  " + hw.RamGiB + " GiB RAM"));
                Row(rows, "Primary display", WizardInfoLabel(
                    hw.ScreenWidth + " × " + hw.ScreenHeight + " @ " + hw.ScreenRefreshHz + " Hz  ·  Windows Developer Mode: " + (hw.DeveloperModeEnabled ? "Enabled" : "Disabled")));
                Row(rows, "Estimated capability", WizardInfoLabel(
                    rec.CapabilityHeadline + Environment.NewLine + rec.CapabilityDetail, false));
                if (!string.IsNullOrEmpty(hw.WarningMessage)) {
                    Row(rows, "Hardware warning", WizardInfoLabel("⚠ " + hw.WarningMessage, false, Color.FromArgb(255, 130, 165)));
                }
                if (!string.IsNullOrEmpty(wizStatusNote)) {
                    Row(rows, "Scan status", WizardInfoLabel(wizStatusNote));
                }

                var rescan = Action("Re-scan hardware", async () => {
                    if (wizScanning) return;
                    wizScanning = true;
                    wizStatusNote = "Scanning GPU via LARP runtime and Windows hardware registry…";
                    RebuildWizardCard(container);
                    try {
                        GpuCaps caps = null;
                        if (File.Exists(install.Runtime)) {
                            try { caps = await Task.Run(() => ReadGpuCaps()); } catch { }
                        }
                        if (container.IsDisposed) return;
                        wizHardware = caps != null
                            ? HardwareAdvisor.DetectLocal(caps.Adapter, caps.VramMiB, caps.GpuUpload, caps.Bar1MiB ?? 0)
                            : HardwareAdvisor.DetectLocal();
                        BuildWizardRecommendation(wizHardware);
                        wizStatusNote = "Hardware scan complete (" + wizHardware.DetectionSource + ").";
                    } catch (Exception ex) {
                        wizStatusNote = "Scan note: " + ex.GetBaseException().Message;
                    } finally {
                        wizScanning = false;
                        if (!container.IsDisposed) RebuildWizardCard(container);
                    }
                });
                var next = Action("Next: Target FPS  →", () => { wizStep = 1; RebuildWizardCard(container); }, true);
                Row(rows, "Continue", WizardInfoLabel("Estimates are hypothetical base FPS without Frame Generation until real benchmarks are collected."), Buttons(rescan, next));
            } else if (wizStep == 1) {
                Row(rows, "Your hardware ceiling", WizardInfoLabel(
                    rec.CapabilityHeadline + Environment.NewLine +
                    (rec.CanHit60Base
                        ? "Your hardware can target 60 FPS base (without FG) — both 60 FPS and 30 FPS presets are available below."
                        : "Your hardware is estimated in the ~30 FPS base tier (without FG). Choose your preferred balance below."),
                    false));
                if (!string.IsNullOrEmpty(hw.WarningMessage)) {
                    Row(rows, "Compatibility note", WizardInfoLabel("⚠ " + hw.WarningMessage, false, Color.FromArgb(255, 130, 165)));
                }

                var presetBox = new DarkCombo {
                    DropDownStyle = ComboBoxStyle.DropDownList,
                    BackColor = Theme.Input, ForeColor = Theme.Text, Font = Theme.Font(8.75f), FlatStyle = FlatStyle.Flat,
                    AccessibleName = "Target base framerate preset"
                };
                foreach (var p in rec.Presets)
                    presetBox.Items.Add(p.Title + "  —  " + p.BaseFpsLabel);
                presetBox.SelectedIndex = wizPresetIndex;
                presetBox.SelectionChangeCommitted += (s, e) => {
                    if (presetBox.SelectedIndex >= 0 && presetBox.SelectedIndex < rec.Presets.Count) {
                        wizPresetIndex = presetBox.SelectedIndex;
                        bool hasRrDll = File.Exists(Path.Combine(install.Full(profile.Dlss), "nvngx_dlssd.dll"));
                        wizRayRecon = rec.Presets[wizPresetIndex].RecommendRayReconstruction && hasRrDll;
                        RebuildWizardCard(container);
                    }
                };
                Row(rows, "Target base FPS (no FG)", presetBox);

                Row(rows, "Preset details", WizardInfoLabel(
                    preset.Badge + "  ·  " + preset.BaseFpsLabel + Environment.NewLine +
                    preset.Description + Environment.NewLine +
                    "Console: " + ConsoleName(preset.Console) + "  ·  Output: " + preset.Resolution +
                    "  ·  RT: " + (preset.RayTracing ? "On" : "Off") +
                    "  ·  Upscaler: " + preset.Upscaler.ToUpperInvariant() + " (" + preset.Quality + ")" +
                    "  ·  Card budget: " + preset.CardBudget + " MiB",
                    false));

                var back = Action("← Back", () => { wizStep = 0; RebuildWizardCard(container); });
                var next = Action("Next: Frame Gen  →", () => { wizStep = 2; RebuildWizardCard(container); }, true);
                Row(rows, "Continue", WizardInfoLabel("Next step asks whether you want Frame Generation on top of this base framerate."), Buttons(back, next));
            } else if (wizStep == 2) {
                Row(rows, "Selected base preset", WizardInfoLabel(
                    preset.Title + "  (" + preset.BaseFpsLabel + ") — base framerate BEFORE Frame Generation."));

                var fgBox = new DarkCombo {
                    DropDownStyle = ComboBoxStyle.DropDownList,
                    BackColor = Theme.Input, ForeColor = Theme.Text, Font = Theme.Font(8.75f), FlatStyle = FlatStyle.Flat,
                    AccessibleName = "Frame generation option"
                };
                foreach (var f in rec.FrameGenChoices) fgBox.Items.Add(f.Label);
                fgBox.SelectedIndex = wizFgIndex;
                fgBox.SelectionChangeCommitted += (s, e) => {
                    if (fgBox.SelectedIndex >= 0 && fgBox.SelectedIndex < rec.FrameGenChoices.Count) {
                        wizFgIndex = fgBox.SelectedIndex;
                        RebuildWizardCard(container);
                    }
                };
                Row(rows, "Frame generation", fgBox);

                string dlssGNote = "";
                if (fg.NeedsDlssG && !File.Exists(Path.Combine(install.Full(profile.Dlss), "nvngx_dlssg.dll"))) {
                    dlssGNote = Environment.NewLine + "Note: nvngx_dlssg.dll was not found in " + profile.Dlss + " — run the Liveleek Installer Extras step or place nvngx_dlssg.dll there.";
                }
                Row(rows, "Estimated smoothness", WizardInfoLabel(
                    HardwareAdvisor.DisplayedFpsText(preset, fg, hw.ScreenRefreshHz) + Environment.NewLine + fg.Note + dlssGNote,
                    false));

                var back = Action("← Back", () => { wizStep = 1; RebuildWizardCard(container); });
                var next = Action("Next: Windows Boost  →", () => { wizStep = 3; RebuildWizardCard(container); }, true);
                Row(rows, "Continue", WizardInfoLabel("Frame generation can be changed at any time in Settings or the in-game F10 menu."), Buttons(back, next));
            } else if (wizStep == 3) {
                bool devOn = HardwareAdvisor.IsDeveloperModeEnabled();
                hw.DeveloperModeEnabled = devOn;

                Row(rows, "Windows Developer Mode", WizardInfoLabel(
                    (devOn ? "Enabled — D3D12 background shader work is disabled during play for steadier frame times."
                           : "Disabled — Enabling Windows Developer Mode lets Liveleek call D3D12 SetBackgroundProcessingMode(DISABLE_BACKGROUND_WORK) to prevent driver background tasks from stealing GPU/CPU time."),
                    false));

                var enableDev = Action(devOn ? "Already enabled" : "Enable Developer Mode (Admin)", () => {
                    var res = HardwareAdvisor.TryEnableDeveloperMode();
                    hw.DeveloperModeEnabled = HardwareAdvisor.IsDeveloperModeEnabled();
                    wizStatusNote = res.Message;
                    message.Text = res.Message;
                    RebuildWizardCard(container);
                }, !devOn);
                enableDev.Enabled = !devOn;
                var openDevSettings = Action("Open Windows Settings", () => {
                    HardwareAdvisor.OpenDeveloperSettings();
                    message.Text = "Opened Windows Developer settings. Toggle Developer Mode on, then click Next.";
                });
                Row(rows, "Performance boost", WizardInfoLabel("Requires administrator approval once (or toggle manually in Windows Settings → For developers)."), Buttons(enableDev, openDevSettings));

                if (hw.SupportsDlss && preset.RayTracing) {
                    bool hasRr = File.Exists(Path.Combine(install.Full(profile.Dlss), "nvngx_dlssd.dll"));
                    var rrCheck = new DarkCheck {
                        Text = wizRayRecon ? "Enabled (DLSS Ray Reconstruction)" : "Disabled (Standard DLSS SR)",
                        AccessibleName = "Wizard DLSS Ray Reconstruction",
                        Checked = wizRayRecon && hasRr,
                        Enabled = hasRr,
                        AutoSize = true,
                        Font = Theme.Font(8.75f),
                        SwitchStyle = true
                    };
                    rrCheck.CheckedChanged += (s, e) => {
                        wizRayRecon = rrCheck.Checked;
                        rrCheck.Text = wizRayRecon ? "Enabled (DLSS Ray Reconstruction)" : "Disabled (Standard DLSS SR)";
                    };
                    Row(rows, "DLSS Ray Reconstruction", rrCheck,
                        WizardInfoLabel(hasRr ? "Replaces stock RT denoisers with NVIDIA RR transformer model." : "Requires nvngx_dlssd.dll in " + profile.Dlss + "."));
                }

                if (!string.IsNullOrEmpty(wizStatusNote)) {
                    Row(rows, "Status", WizardInfoLabel(wizStatusNote));
                }

                var back = Action("← Back", () => { wizStep = 2; RebuildWizardCard(container); });
                var next = Action("Next: Review & Apply  →", () => { wizStep = 4; RebuildWizardCard(container); }, true);
                Row(rows, "Continue", WizardInfoLabel("Review every change before anything is written to liveleek.json."), Buttons(back, next));
            } else {
                var sel = BuildCurrentWizardSelection(hw, preset, fg);
                var lines = HardwareAdvisor.DescribeSelection(sel, hw);
                Row(rows, "Hardware detected", WizardInfoLabel(hw.SummaryLine, false));
                Row(rows, "Settings to apply", WizardInfoLabel(string.Join(Environment.NewLine, lines), false));
                if (!string.IsNullOrEmpty(wizStatusNote)) {
                    Row(rows, "Result", WizardInfoLabel(wizStatusNote, false, Theme.Cyan));
                }

                var back = Action("← Back", () => { wizStep = 3; RebuildWizardCard(container); });
                var apply = Action("Apply optimized settings", () => Apply(() => {
                    ApplyWizardSelection(sel, hw);
                    wizStatusNote = "Saved optimized profile (" + preset.Title + ") to liveleek.json. Previous settings backed up to liveleek.json.bak.";
                    message.Text = "Hardware Wizard settings applied (" + preset.Title + ").";
                    RebuildWizardCard(container);
                }), true);
                var goPlay = Action("Go to Play  →", () => ShowPage("Play"));
                Row(rows, "Save profile", WizardInfoLabel("Preserves your game folder, saves, caches, and controls INI."), Buttons(back, apply, goPlay));
            }
        }

        WizardSelection BuildCurrentWizardSelection(HardwareSnapshot hw, TargetPreset preset, FrameGenChoice fg) {
            return new WizardSelection {
                Preset = preset,
                FrameGen = fg,
                EnableRayReconstruction = wizRayRecon && preset.RayTracing && hw.SupportsDlss,
                EnableDeveloperMode = !hw.DeveloperModeEnabled && wizDevModeRequested,
                RefreshHz = HardwareAdvisor.RecommendedRefresh(hw),
                MaxFpsLimit = "Off"
            };
        }

        void ApplyWizardSelection(WizardSelection sel, HardwareSnapshot hw) {
            var p = sel.Preset;
            var fg = sel.FrameGen;
            profile.Console = p.Console;
            profile.RayTracing = p.RayTracing;
            profile.Resolution = p.Resolution;
            profile.TitleCap = p.TitleCap;
            profile.Refresh = sel.RefreshHz ?? HardwareAdvisor.RecommendedRefresh(hw);
            profile.MaxFps = sel.MaxFpsLimit ?? "Off";
            profile.Upscaler = p.Upscaler;
            profile.Quality = p.Quality;
            profile.DlssPreset = p.DlssPreset ?? "M";
            profile.RayReconstruction = sel.EnableRayReconstruction && p.RayTracing && hw.SupportsDlss &&
                File.Exists(Path.Combine(install.Full(profile.Dlss), "nvngx_dlssd.dll"));

            // If user selected DLSS upscaler/FG but DLL isn't installed yet, keep their preference only if DLL exists;
            // otherwise fall back safely so Install.Check doesn't block launch unexpectedly.
            bool hasDlss = File.Exists(Path.Combine(install.Full(profile.Dlss), "nvngx_dlss.dll"));
            bool hasDlssG = File.Exists(Path.Combine(install.Full(profile.Dlss), "nvngx_dlssg.dll"));
            if (profile.Upscaler == "dlss" && !hasDlss) {
                profile.Upscaler = File.Exists(Path.Combine(install.Full(profile.Fsr), "amd_fidelityfx_loader_dx12.dll")) ? "fsr" : "off";
            }
            if (fg.Multiplier > 1 && fg.Generator == "dlss" && !hasDlssG) {
                profile.FrameGen = "off";
                profile.Generator = "dlss";
            } else {
                profile.FrameGen = fg.FrameGen;
                profile.Generator = fg.Generator;
            }

            profile.StreamBudget = p.StreamBudget;
            profile.CardBudget = p.CardBudget;
            profile.Warmup = p.Warmup;
            profile.MipEviction = p.MipEviction;
            profile.TexturePressure = p.TexturePressure;

            // Remove hardware-specific keys that should not linger when switching tiers (e.g. RT OMM or NO_RT).
            foreach (string transient in new[] {
                "LARP_RT_OMM_REPLACE", "LARP_RT_OWN_COMPACTION", "LARP_ALLOW_NO_RT",
                "LARP_AMBIENT", "LARP_TEXTURE_DETAIL", "LARP_REBAR_FED_HEAP", "LARP_CVV"
            }) {
                profile.Advanced.Remove(transient);
            }
            foreach (var kv in p.Advanced) {
                if (!install.Managed(kv.Key)) profile.Advanced[kv.Key] = kv.Value;
            }
            Save();
        }

        static Label WizardInfoLabel(string text, bool muted = true, Color? color = null) {
            var label = Label(text, 9.25f, !muted && !color.HasValue, color ?? (muted ? Theme.Muted : Theme.Text));
            label.AutoEllipsis = false;
            label.AutoSize = true;
            label.MaximumSize = new Size(560, 0);
            label.MinimumSize = new Size(0, 32);
            return label;
        }
    }
}
