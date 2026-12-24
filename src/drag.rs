//! Dragging something onto the dock. Windows sends no `WM_MOUSEMOVE` during a
//! drag: we have to register as a drop target to find out. The dock does not
//! keep what is dragged; it shows itself and, when the drag lingers over an
//! icon, brings that app to the front so it can be dropped there, as the
//! taskbar does.

use windows::Win32::Foundation::{HWND, POINT, POINTL};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::core::{Ref, Result, implement};

#[implement(IDropTarget)]
struct Target {
    /// The `HWND`, as an integer: `implement` requires it to be `Send`.
    hwnd: isize,
}

pub fn register(hwnd: HWND) {
    let target: IDropTarget = Target {
        hwnd: hwnd.0 as isize,
    }
    .into();
    if let Err(e) = unsafe { RegisterDragDrop(hwnd, &target) } {
        crate::util::dbg_log!("arrastre: {e}");
    }
}

pub fn unregister(hwnd: HWND) {
    unsafe {
        let _ = RevokeDragDrop(hwnd);
    }
}

impl Target_Impl {
    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }

    fn over(&self, pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        crate::window::drag_over(self.hwnd(), POINT { x: pt.x, y: pt.y });
        if !effect.is_null() {
            // SAFETY: OLE passes a pointer that is valid during the call.
            unsafe { *effect = DROPEFFECT_NONE };
        }
        Ok(())
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        _data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.over(pt, effect)
    }

    fn DragOver(
        &self,
        _keys: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.over(pt, effect)
    }

    fn DragLeave(&self) -> Result<()> {
        crate::window::drag_leave(self.hwnd());
        Ok(())
    }

    fn Drop(
        &self,
        _data: Ref<IDataObject>,
        _keys: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        if !effect.is_null() {
            // SAFETY: same as in `over`.
            unsafe { *effect = DROPEFFECT_NONE };
        }
        crate::window::drag_leave(self.hwnd());
        Ok(())
    }
}
