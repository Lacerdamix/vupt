//! Atalhos globais por CGEventTap: os atalhos do clipboard (⌘ ⇧ V) e do alternador (⌥ Tab) vêm do config.

use std::ffi::c_void;
use std::ptr::{null_mut, NonNull};
use std::sync::atomic::{AtomicPtr, Ordering};

use objc2_core_foundation::{kCFRunLoopCommonModes, CFMachPort, CFRetained, CFRunLoop};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventTapLocation, CGEventTapOptions,
    CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

use crate::config::{self, Hotkey};
use crate::switcher;

/// O tap vive até o processo acabar; o callback precisa dele para religar.
static TAP: AtomicPtr<CFMachPort> = AtomicPtr::new(null_mut());

const MODIFIERS: CGEventFlags = CGEventFlags::MaskCommand
    .union(CGEventFlags::MaskShift)
    .union(CGEventFlags::MaskAlternate)
    .union(CGEventFlags::MaskControl);

/// O atalho com exatamente esses modificadores (para não roubar outros atalhos).
/// No alternador o ⇧ é livre: ele inverte o sentido.
fn pressed(hotkey: Hotkey, keycode: i64, flags: CGEventFlags, shift_free: bool) -> bool {
    let mut mods = flags.intersection(MODIFIERS);
    if shift_free {
        mods = mods.difference(CGEventFlags::MaskShift);
    }
    keycode == hotkey.keycode && mods == hotkey.mods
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
            switcher::resync();
        }
        return event.as_ptr();
    }

    let flags = CGEvent::flags(Some(event.as_ref()));
    let cfg = config::get();
    if ty == CGEventType::FlagsChanged {
        if !flags.contains(cfg.switcher_hotkey.mods) && switcher::is_open() {
            switcher::commit(); // soltou o ⌥
        }
    } else if ty == CGEventType::KeyDown {
        let keycode =
            CGEvent::integer_value_field(Some(event.as_ref()), CGEventField::KeyboardEventKeycode);
        if cfg.switcher_enabled && pressed(cfg.switcher_hotkey, keycode, flags, true) {
            switcher::step(if flags.contains(CGEventFlags::MaskShift) { -1 } else { 1 });
            return null_mut(); // engole: o app em foco não recebe o Tab
        }
        if switcher::is_open() {
            switcher::key(keycode);
            return null_mut(); // com o painel aberto nenhuma tecla vaza para o app
        }
        if cfg.clipboard_enabled && pressed(cfg.clipboard_hotkey, keycode, flags, false) {
            crate::clipboard::toggle();
            return null_mut();
        }
    }
    event.as_ptr()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn so_os_atalhos_disparam() {
        let alt = CGEventFlags::MaskAlternate;
        let tab = Hotkey { keycode: 48, mods: alt };
        assert!(pressed(tab, 48, alt, true));
        assert!(pressed(tab, 48, alt | CGEventFlags::MaskShift, true));
        assert!(!pressed(tab, 48, CGEventFlags::empty(), true));
        assert!(!pressed(tab, 48, alt | CGEventFlags::MaskCommand, true));
        assert!(!pressed(tab, 0, alt, true));

        let cmd_shift = CGEventFlags::MaskCommand | CGEventFlags::MaskShift;
        let v = Hotkey { keycode: 9, mods: cmd_shift };
        assert!(pressed(v, 9, cmd_shift, false));
        assert!(!pressed(v, 9, CGEventFlags::MaskCommand, false)); // ⌘V normal passa
        assert!(!pressed(v, 9, cmd_shift | alt, false));
    }
}
