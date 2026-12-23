//! Atalhos globais por CGEventTap. Por ora só detecta e loga o ⌥ Tab (marco 3).

use std::ffi::c_void;
use std::ptr::{null_mut, NonNull};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRetained, CFRunLoop};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

const KEY_TAB: i64 = 48;

/// O tap vive até o processo acabar; o callback precisa dele para religar.
static TAP: AtomicPtr<CFMachPort> = AtomicPtr::new(null_mut());
static ALT_DOWN: AtomicBool = AtomicBool::new(false);

/// ⌥ Tab ou ⌥ ⇧ Tab, sem ⌘ nem ⌃ (para não roubar outros atalhos).
fn is_alt_tab(keycode: i64, flags: CGEventFlags) -> bool {
    keycode == KEY_TAB
        && flags.contains(CGEventFlags::MaskAlternate)
        && !flags.intersects(CGEventFlags::MaskCommand | CGEventFlags::MaskControl)
}

/// Cria o tap e liga no run loop principal. `false` se o macOS recusar
/// (falta Acessibilidade).
pub fn install() -> bool {
    let mask = 1u64 << CGEventType::KeyDown.0 | 1u64 << CGEventType::FlagsChanged.0;
    let Some(tap) = (unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(callback),
            null_mut(),
        )
    }) else {
        return false;
    };
    let source = CFMachPort::new_run_loop_source(None, Some(&tap), 0).expect("run loop source");
    CFRunLoop::main()
        .expect("run loop principal")
        .add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
    CGEvent::tap_enable(&tap, true);
    TAP.store(CFRetained::into_raw(tap).as_ptr(), Ordering::Relaxed);
    eprintln!("vupt: event tap ativo");
    true
}

unsafe extern "C-unwind" fn callback(
    _proxy: CGEventTapProxy,
    ty: CGEventType,
    event: NonNull<CGEvent>,
    _user_info: *mut c_void,
) -> *mut CGEvent {
    // O sistema desliga o tap se ele demorar ou em alguns casos de entrada do usuário.
    if ty == CGEventType::TapDisabledByTimeout || ty == CGEventType::TapDisabledByUserInput {
        if let Some(tap) = TAP.load(Ordering::Relaxed).as_ref() {
            CGEvent::tap_enable(tap, true);
            eprintln!("vupt: event tap religado");
        }
        return event.as_ptr();
    }

    let flags = CGEvent::flags(Some(event.as_ref()));
    if ty == CGEventType::FlagsChanged {
        let alt = flags.contains(CGEventFlags::MaskAlternate);
        if ALT_DOWN.swap(alt, Ordering::Relaxed) != alt {
            // ponytail: eprintln; trocar por tracing quando os logs precisarem de níveis
            eprintln!("vupt: ⌥ {}", if alt { "pressionado" } else { "solto" });
        }
    } else if ty == CGEventType::KeyDown {
        let keycode =
            CGEvent::integer_value_field(Some(event.as_ref()), CGEventField::KeyboardEventKeycode);
        if is_alt_tab(keycode, flags) {
            let back = flags.contains(CGEventFlags::MaskShift);
            eprintln!("vupt: ⌥ {}Tab", if back { "⇧ " } else { "" });
            return null_mut(); // engole: o app em foco não recebe o Tab
        }
    }
    event.as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_alt_tab_dispara() {
        let alt = CGEventFlags::MaskAlternate;
        assert!(is_alt_tab(KEY_TAB, alt));
        assert!(is_alt_tab(KEY_TAB, alt | CGEventFlags::MaskShift));
        assert!(!is_alt_tab(KEY_TAB, CGEventFlags::empty()));
        assert!(!is_alt_tab(KEY_TAB, alt | CGEventFlags::MaskCommand));
        assert!(!is_alt_tab(0, alt));
    }
}
