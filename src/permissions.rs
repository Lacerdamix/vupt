//! Permissão de Acessibilidade: pede uma vez e espera o usuário liberar.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};

use objc2_core_foundation::{
    kCFRunLoopCommonModes, CFAbsoluteTimeGetCurrent, CFDictionary, CFRunLoop, CFRunLoopTimer,
    CFString,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: &'static CFString;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const CFDictionary) -> bool;
}

/// Função a chamar quando a permissão existir. Devolve `false` para tentar de novo.
static ON_TRUSTED: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());

/// Chama `f` assim que o processo tiver Acessibilidade. Se faltar, o macOS mostra o
/// aviso que leva a Ajustes → Privacidade e Segurança → Acessibilidade, e checamos
/// de novo a cada 2 s (uma chamada barata) até liberar e `f` devolver `true`.
pub fn when_trusted(f: fn() -> bool) {
    if unsafe { AXIsProcessTrusted() } && f() {
        return;
    }
    eprintln!("vupt: aguardando permissão de Acessibilidade");
    // NSString e NSDictionary são toll-free bridged com CFString e CFDictionary.
    let key: &NSString = unsafe { &*(kAXTrustedCheckOptionPrompt as *const CFString).cast() };
    let options = NSDictionary::from_slices(&[key], &[&*NSNumber::new_bool(true)]);
    unsafe { AXIsProcessTrustedWithOptions((&*options as *const NSDictionary<_, _>).cast()) };

    ON_TRUSTED.store(f as *mut (), Ordering::Relaxed);
    let timer = unsafe {
        CFRunLoopTimer::new(
            None,
            CFAbsoluteTimeGetCurrent() + 2.0,
            2.0,
            0,
            0,
            Some(poll),
            std::ptr::null_mut(),
        )
    }
    .expect("CFRunLoopTimerCreate");
    CFRunLoop::main()
        .expect("run loop principal")
        .add_timer(Some(&timer), unsafe { kCFRunLoopCommonModes });
}

unsafe extern "C-unwind" fn poll(timer: *mut CFRunLoopTimer, _: *mut c_void) {
    if !AXIsProcessTrusted() {
        return;
    }
    let f: fn() -> bool = std::mem::transmute(ON_TRUSTED.load(Ordering::Relaxed));
    if f() {
        eprintln!("vupt: Acessibilidade liberada");
        (*timer).invalidate();
    }
}

/// O Vupt já tem a permissão de Acessibilidade?
pub fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}
