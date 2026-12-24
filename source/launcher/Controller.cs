using System;
using System.Collections.Generic;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Windows.Forms;

namespace Liveleek {
    internal sealed partial class Launcher {
        static readonly string[] LauncherPages={"Play","Mods","Settings","Setup","Files","Activity","Updates"};
        readonly Timer controllerTimer=new Timer { Interval=33 };
        const int Up=1, Down=2, PadLeft=4, PadRight=8, Accept=0x1000, Back=0x2000, LB=0x100, RB=0x200;
        const int Directions=Up|Down|PadLeft|PadRight;
        int previousPad, previousDirection, repeatAt;
        IntPtr previousPadWindow;
        bool xinputAvailable=true;
        Control padEditor;

        [StructLayout(LayoutKind.Sequential)]
        struct ControllerState {
            public uint Packet;
            public ushort Buttons;
            public byte LeftTrigger, RightTrigger;
            public short X, Y, RightX, RightY;
        }
        [DllImport("xinput1_4.dll")] static extern uint XInputGetState(uint index,out ControllerState state);
        [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr window,uint command);
        [DllImport("user32.dll")] static extern IntPtr GetFocus();
        [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window,uint message,IntPtr wParam,IntPtr lParam);

        bool TryReadController(out int input) {
            input=0;
            if(!xinputAvailable) return false;
            try {
                for(uint index=0;index<4;index++) {
                    ControllerState state;
                    if(XInputGetState(index,out state)!=0) continue;
                    input=state.Buttons & (Directions|Accept|Back|LB|RB);
                    if((input & Directions)==0) input|=StickDirection(state.X,state.Y);
                    return true;
                }
            } catch(DllNotFoundException) { xinputAvailable=false; }
              catch(EntryPointNotFoundException) { xinputAvailable=false; }
            return false;
        }

        static int StickDirection(int x,int y) {
            int ax=Math.Abs(x), ay=Math.Abs(y);
            if(Math.Max(ax,ay)<16000) return 0;
            return ax>ay ? (x<0?PadLeft:PadRight) : (y<0?Down:Up);
        }

        bool OwnsForeground(IntPtr foreground) {
            for(var window=foreground;window!=IntPtr.Zero;window=GetWindow(window,4)) {
                if(window==Handle) return true; // GW_OWNER includes native modal dialogs.
            }
            return false;
        }

        void PollController(object sender,EventArgs e) {
            if(IsDisposed || !IsHandleCreated || Running || WindowState==FormWindowState.Minimized) {
                previousPadWindow=IntPtr.Zero;
                return;
            }
            var foreground=GetForegroundWindow();
            int buttons;
            if(!OwnsForeground(foreground) || !TryReadController(out buttons)) {
                previousPadWindow=IntPtr.Zero;
                return;
            }
            int direction=buttons & Directions;
            direction&=-direction; // One navigation step per poll, even with opposing directions held.
            int now=Environment.TickCount;
            if(previousPadWindow!=foreground) {
                // Require new presses when focus changes, including after opening a confirmation.
                previousPadWindow=foreground; previousPad=buttons; previousDirection=direction;
                repeatAt=unchecked(now+380);
                return;
            }
            int pressed=buttons & ~previousPad;
            previousPad=buttons;
            bool step=direction!=0 && (direction!=previousDirection || unchecked(now-repeatAt)>=0);
            if(step) repeatAt=unchecked(now+(direction!=previousDirection?380:110));
            previousDirection=direction;

            if(foreground!=Handle) {
                // Deliver keys only to the active owned dialog on this UI thread.
                var target=GetFocus();
                if(target!=IntPtr.Zero) {
                    if((pressed & Back)!=0) PostControllerKey(target,Keys.Escape);
                    else if((pressed & Accept)!=0) PostControllerKey(target,Keys.Enter);
                    else if(step) PostControllerKey(target,DirectionKey(direction));
                }
                return;
            }
            if(pressed==0 && !step) return;
            var focused=FocusedControl(this);
            if(padEditor!=null && padEditor!=focused) EndControllerEdit();
            var combo=focused as ComboBox;
            if(combo!=null && combo.DroppedDown) {
                var target=GetFocus();
                if(target==IntPtr.Zero) target=combo.Handle;
                if((pressed & Back)!=0) PostControllerKey(target,Keys.Escape);
                else if((pressed & Accept)!=0) PostControllerKey(target,Keys.Enter);
                else if(step && (direction==Up || direction==Down)) PostControllerKey(target,DirectionKey(direction));
                return;
            }
            if((pressed & (LB|RB))!=0) {
                EndControllerEdit();
                int index=Array.IndexOf(LauncherPages,page);
                int next=(index+LauncherPages.Length+((pressed & LB)!=0?-1:1))%LauncherPages.Length;
                ShowPage(LauncherPages[next]);
                nav[page].Focus();
            } else if((pressed & Back)!=0) {
                if(padEditor!=null) { EndControllerEdit(); return; }
                if(page!="Play") ShowPage("Play");
                nav[page].Focus();
            } else if((pressed & Accept)!=0) {
                SelectWithController(focused);
            } else if(step) {
                if(padEditor!=null && padEditor==focused && (direction==Up || direction==Down)) {
                    ChangeControllerValue(focused,direction==Up?-1:1);
                    return;
                }
                EndControllerEdit();
                MoveControllerFocus(focused,direction);
            }
        }

        static void PostControllerKey(IntPtr window,Keys key) {
            PostMessage(window,0x100,(IntPtr)(int)key,(IntPtr)1); // WM_KEYDOWN
            PostMessage(window,0x101,(IntPtr)(int)key,unchecked((IntPtr)(int)0xc0000001)); // WM_KEYUP
        }

        static Keys DirectionKey(int direction) {
            if(direction==Up) return Keys.Up;
            if(direction==Down) return Keys.Down;
            return direction==PadLeft ? Keys.Left : Keys.Right;
        }

        static Control FocusedControl(Control parent) {
            foreach(Control child in parent.Controls) {
                if(child.Focused) return child;
                if(child.ContainsFocus) {
                    if(child is NumericUpDown || child is ComboBox) return child;
                    return FocusedControl(child) ?? child;
                }
            }
            return null;
        }

        void SelectWithController(Control focused) {
            if(!IsControllerTarget(focused)) { nav[page].Focus(); return; }
            var button=focused as Button;
            if(button!=null) { button.PerformClick(); return; }
            var box=focused as CheckBox;
            if(box!=null) { box.Checked=!box.Checked; return; }
            var combo=focused as ComboBox;
            if(combo!=null && combo.Items.Count>0) { combo.DroppedDown=true; return; }
            if(focused is ListBox || focused is NumericUpDown) {
                if(padEditor==focused) EndControllerEdit();
                else {
                    padEditor=focused;
                    message.Text=ControllerEditHint;
                }
            }
        }

        const string ControllerEditHint="Up / Down: Change value   ·   A / B: Finish";
        void EndControllerEdit() {
            padEditor=null;
            if(message.Text==ControllerEditHint) message.Text="";
        }

        static void ChangeControllerValue(Control target,int step) {
            var list=target as ListBox;
            if(list!=null && list.Items.Count>0)
                list.SelectedIndex=Math.Min(list.Items.Count-1,Math.Max(0,list.SelectedIndex+step));
            var number=target as NumericUpDown;
            if(number!=null)
                number.Value=Math.Min(number.Maximum,Math.Max(number.Minimum,number.Value-step*number.Increment));
        }

        static bool IsControllerTarget(Control control) {
            return control!=null && !control.IsDisposed && control.Visible && control.Enabled && control.CanSelect && control.TabStop &&
                (control is Button || control is CheckBox || control is ComboBox || control is ListBox ||
                    control is NumericUpDown || (control is TextBoxBase && !((TextBoxBase)control).ReadOnly));
        }

        static IEnumerable<Control> ControllerTargets(Control parent) {
            foreach(Control child in parent.Controls) {
                if(IsControllerTarget(child)) yield return child;
                else if(child.Visible && child.Enabled)
                    foreach(var target in ControllerTargets(child)) yield return target;
            }
        }

        void MoveControllerFocus(Control focused,int direction) {
            if(!IsControllerTarget(focused)) { nav[page].Focus(); return; }
            var origin=ControlCenter(focused);
            Control best=null;
            long bestScore=Int64.MaxValue;
            // Keep vertical moves in the current column where there is a close match.
            // Off-screen controls remain candidates so D-pad movement can scroll a page.
            Action<Control> consider=target=>{
                var center=ControlCenter(target);
                int x=center.X-origin.X, y=center.Y-origin.Y;
                bool vertical=direction==Up || direction==Down;
                int along=vertical?y:x, across=vertical?x:y;
                if(direction==Up || direction==PadLeft) along=-along;
                if(along<=0) return;
                long score=along+(long)Math.Abs(across)*3;
                if(score<bestScore) { best=target; bestScore=score; }
            };
            foreach(var target in ControllerTargets(sidebar)) consider(target);
            foreach(var target in ControllerTargets(main)) consider(target);
            if(Fallback!=null) foreach(var target in ControllerTargets(Fallback)) consider(target);
            if(best==null) return;
            best.Focus();
            for(Control parent=best.Parent;parent!=null && parent!=this;parent=parent.Parent) {
                var scroll=parent as ScrollableControl;
                if(scroll!=null && scroll.AutoScroll) scroll.ScrollControlIntoView(best);
            }
        }

        static Point ControlCenter(Control control) {
            return control.PointToScreen(new Point(control.Width/2,control.Height/2));
        }

        internal static void TestControllerNavigation() {
            if(StickDirection(15000,15000)!=0 || StickDirection(-32768,0)!=PadLeft ||
                StickDirection(0,32767)!=Up || StickDirection(17000,-19000)!=Down ||
                StickDirection(18000,0)!=PadRight) throw new Exception("Controller stick mapping failed.");
        }
    }
}
