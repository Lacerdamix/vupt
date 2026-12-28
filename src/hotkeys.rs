//! Atalhos globais. O alternador (⌥ Tab) usa um CGEventTap, porque precisa saber quando o ⌥ é
//! solto. Os outros são registrados no sistema (RegisterEventHotKey): com o cursor num campo de
//! senha o macOS esconde o teclado de todo event tap, e só o atalho registrado ainda chega.

use std::ffi::c_void;
use std::ptr::{null_mut, NonNull};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::Mutex;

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

const KEY_ESC: i64 = 53;
const NONE: usize = usize::MAX;
/// O atalho (config::HOT_*) que o painel espera a pessoa apertar para trocar.
static RECORDING: AtomicUsize = AtomicUsize::new(NONE);

/// Liga ou desliga a espera: a próxima tecla vira o atalho, em vez de disparar um.
pub fn record(which: Option<usize>) {
    let was = RECORDING.swap(which.unwrap_or(NONE), Ordering::Relaxed);
    // Registrado, o atalho não chegaria ao tap para ser gravado.
    match which {
        Some(_) => unregister(),
        None if was != NONE => register(),
        None => {}
    }
}

pub fn recording() -> Option<usize> {
    Some(RECORDING.load(Ordering::Relaxed)).filter(|which| *which != NONE)
}

#[repr(C)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetEventDispatcherTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: unsafe extern "C-unwind" fn(*mut c_void, *mut c_void, *mut c_void) -> i32,
        count: usize,
        types: *const [u32; 2],
        data: *mut c_void,
        out: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(key: u32, mods: u32, id: HotKeyId, target: *mut c_void, options: u32, out: *mut *mut c_void) -> i32;
    fn UnregisterEventHotKey(hotkey: *mut c_void) -> i32;
    fn GetEventParameter(
        event: *mut c_void,
        name: u32,
        ty: u32,
        actual_type: *mut u32,
        size: usize,
        actual_size: *mut usize,
        out: *mut c_void,
    ) -> i32;
}

const fn code(text: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*text)
}

/// As referências dos atalhos registrados, para poder soltar.
static REGISTERED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// Os ids de `config::HOT_*` valem por si; os de arrumar janelas começam aqui.
const ARRANGE: usize = 10;
const ARROWS: [(i64, switcher::Place); 4] = [
    (123, switcher::Place::Left),
    (124, switcher::Place::Right),
    (126, switcher::Place::Full),
    (125, switcher::Place::NextScreen),
];

/// Os modificadores no formato do RegisterEventHotKey.
fn carbon_mods(mods: CGEventFlags) -> u32 {
    [
        (CGEventFlags::MaskCommand, 0x100),
        (CGEventFlags::MaskShift, 0x200),
        (CGEventFlags::MaskAlternate, 0x800),
        (CGEventFlags::MaskControl, 0x1000),
    ]
    .iter()
    .filter(|(flag, _)| mods.contains(*flag))
    .map(|(_, bit)| bit)
    .sum()
}

/// Escuta os atalhos registrados. Não precisa de permissão nenhuma. Uma vez só, na partida.
pub fn listen() {
    let types = [[code(b"keyb"), 5]]; // kEventHotKeyPressed
    unsafe { InstallEventHandler(GetEventDispatcherTarget(), fired, 1, types.as_ptr(), null_mut(), null_mut()) };
    register();
}

fn register() {
    unregister();
    let cfg = config::get();
    let mut keys = Vec::new();
    if cfg.clipboard_enabled {
        keys.push((config::HOT_CLIP, config::hotkey_of(config::HOT_CLIP)));
        keys.push((config::HOT_PLAIN, config::hotkey_of(config::HOT_PLAIN)));
    }
    if cfg.palette_enabled {
        keys.push((config::HOT_PALETTE, config::hotkey_of(config::HOT_PALETTE)));
    }
    if cfg.arrange_enabled {
        let mods = CGEventFlags::MaskControl | CGEventFlags::MaskAlternate;
        keys.extend(ARROWS.iter().enumerate().map(|(i, (keycode, _))| (ARRANGE + i, Hotkey { keycode: *keycode, mods })));
    }
    let mut registered = REGISTERED.lock().unwrap();
    for (id, key) in keys {
        let mut hotkey = null_mut();
        let status = unsafe {
            RegisterEventHotKey(
                key.keycode as u32,
                carbon_mods(key.mods),
                HotKeyId { signature: code(b"vupt"), id: id as u32 },
                GetEventDispatcherTarget(),
                0,
                &mut hotkey,
            )
        };
        if status == 0 {
            registered.push(hotkey as usize);
        } else {
            eprintln!("vupt: atalho {} recusado pelo sistema ({status})", key.text());
        }
    }
}

fn unregister() {
    for hotkey in REGISTERED.lock().unwrap().drain(..) {
        unsafe { UnregisterEventHotKey(hotkey as *mut c_void) };
    }
}

unsafe extern "C-unwind" fn fired(_next: *mut c_void, event: *mut c_void, _data: *mut c_void) -> i32 {
    let mut id = HotKeyId { signature: 0, id: 0 };
    let size = std::mem::size_of::<HotKeyId>();
    let out = (&raw mut id).cast();
    if GetEventParameter(event, code(b"----"), code(b"hkid"), null_mut(), size, null_mut(), out) == 0 {
        match id.id as usize {
            config::HOT_CLIP => crate::clipboard::toggle(),
            config::HOT_PLAIN => crate::clipboard::paste_plain(),
            config::HOT_PALETTE => crate::palette::toggle(),
            id => {
                if let Some((_, place)) = id.checked_sub(ARRANGE).and_then(|i| ARROWS.get(i)) {
                    switcher::arrange(*place);
                }
            }
        }
    }
    0
}

/// O atalho do alternador, com exatamente esses modificadores (para não roubar outros
/// atalhos). O ⇧ é livre: ele inverte o sentido.
fn pressed(hotkey: Hotkey, keycode: i64, flags: CGEventFlags) -> bool {
    let mods = flags.intersection(MODIFIERS).difference(CGEventFlags::MaskShift);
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
    let switch_key = config::hotkey_of(config::HOT_SWITCH);
    if ty == CGEventType::FlagsChanged {
        if !flags.contains(switch_key.mods) && switcher::is_open() {
            switcher::commit(); // soltou o ⌥
        }
    } else if ty == CGEventType::KeyDown {
        let keycode =
            CGEvent::integer_value_field(Some(event.as_ref()), CGEventField::KeyboardEventKeycode);
        // Tecla segurada repete: a repetição anda no alternador aberto, mas não abre nada.
        let repeat =
            CGEvent::integer_value_field(Some(event.as_ref()), CGEventField::KeyboardEventAutorepeat) != 0;
        if let Some(which) = recording() {
            if !repeat {
                let new = Hotkey { keycode, mods: flags.intersection(MODIFIERS) };
                crate::window::hotkey_pressed(which, (keycode != KEY_ESC).then_some(new));
            }
            return null_mut();
        }
        if cfg.switcher_enabled && pressed(switch_key, keycode, flags) {
            if !repeat || switcher::is_open() {
                switcher::step(if flags.contains(CGEventFlags::MaskShift) { -1 } else { 1 });
            }
            return null_mut(); // engole: o app em foco não recebe o Tab
        }
        if switcher::is_open() {
            switcher::key(keycode);
            return null_mut(); // com o painel aberto nenhuma tecla vaza para o app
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
        assert!(pressed(tab, 48, alt));
        assert!(pressed(tab, 48, alt | CGEventFlags::MaskShift));
        assert!(!pressed(tab, 48, CGEventFlags::empty()));
        assert!(!pressed(tab, 48, alt | CGEventFlags::MaskCommand));
        assert!(!pressed(tab, 0, alt));

        assert_eq!(carbon_mods(CGEventFlags::MaskCommand | CGEventFlags::MaskShift), 0x300);
        assert_eq!(carbon_mods(CGEventFlags::MaskControl | alt), 0x1800);
    }
}
