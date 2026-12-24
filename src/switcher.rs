//! Alternador de janelas (⌥ Tab): lista por uso recente, grade com ícone + título, foco ao soltar o ⌥.
//! Sem miniaturas, para não precisar de Gravação de Tela.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSBackingStoreType, NSBox,
    NSBoxType, NSColor, NSImageView, NSLineBreakMode, NSPanel, NSRunningApplication, NSScreen,
    NSTextAlignment, NSTextField, NSTitlePosition, NSView, NSWindowCollectionBehavior,
    NSWindowStyleMask, NSWindowTitleVisibility, NSWorkspace,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGEventSource, CGEventSourceStateID, CGWindowListCopyWindowInfo,
    CGWindowListOption,
};
use objc2_foundation::{
    ns_string, NSArray, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString,
};

const KEY_ESC: i64 = 53;
const KEY_Q: i64 = 12;
const KEY_W: i64 = 13;
const KEY_M: i64 = 46;
const KEY_LEFT: i64 = 123;
const KEY_RIGHT: i64 = 124;

const CELL_W: f64 = 128.0;
const CELL_H: f64 = 116.0;
const ICON: f64 = 64.0;
const PAD: f64 = 14.0;

// AXUIElement e os valores de atributo são tipos CF, que o runtime do Objective-C enxerga
// como objetos; por isso entram como AnyObject, sem o crate objc2-application-services.
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> *mut AnyObject;
    fn AXUIElementCopyAttributeValue(el: &AnyObject, attr: &NSString, value: *mut *mut AnyObject) -> i32;
    fn AXUIElementSetAttributeValue(el: &AnyObject, attr: &NSString, value: &AnyObject) -> i32;
    fn AXUIElementPerformAction(el: &AnyObject, action: &NSString) -> i32;
    fn AXUIElementSetMessagingTimeout(el: &AnyObject, seconds: f32) -> i32;
    /// ponytail: API privada, a mesma que AltTab e yabai usam para ligar a janela AX ao id do
    /// CGWindowList. Se a Apple tirar, casar por posição e tamanho.
    fn _AXUIElementGetWindow(el: &AnyObject, id: *mut u32) -> i32;
}

fn ax_attr(el: &AnyObject, name: &NSString) -> Option<Retained<AnyObject>> {
    let mut value = std::ptr::null_mut();
    // SAFETY: `el` é um AXUIElement vivo; em sucesso `value` vem com +1 (regra Copy).
    unsafe {
        if AXUIElementCopyAttributeValue(el, name, &mut value) != 0 {
            return None;
        }
        Retained::from_raw(value)
    }
}

fn ax_string(el: &AnyObject, name: &NSString) -> String {
    ax_attr(el, name)
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn ax_bool(el: &AnyObject, name: &NSString) -> bool {
    ax_attr(el, name).and_then(|v| v.downcast::<NSNumber>().ok()).is_some_and(|n| n.boolValue())
}

fn ax_set_bool(el: &AnyObject, name: &NSString, value: bool) {
    unsafe { AXUIElementSetAttributeValue(el, name, &NSNumber::new_bool(value)) };
}

pub struct Win {
    ax: Retained<AnyObject>,
    app: Retained<NSRunningApplication>,
    label: String,
    minimized: bool,
}

impl Win {
    /// "App — título", para listas de texto.
    pub fn text(&self) -> String {
        let name = self.app.localizedName().map(|n| n.to_string()).unwrap_or_default();
        if self.label == name {
            name
        } else {
            format!("{name} — {}", self.label)
        }
    }

    /// Traz a janela para a frente, mesmo minimizada ou com o app oculto.
    pub fn focus(&self) {
        if self.minimized {
            ax_set_bool(&self.ax, ns_string!("AXMinimized"), false);
        }
        if self.app.isHidden() {
            self.app.unhide();
        }
        unsafe { AXUIElementPerformAction(&self.ax, ns_string!("AXRaise")) };
        ax_set_bool(&self.ax, ns_string!("AXMain"), true);
        self.app.activateWithOptions(NSApplicationActivationOptions::empty());
    }
}

/// As janelas abertas, da mais recente para a mais antiga. Precisa de Acessibilidade.
pub fn windows() -> Vec<Win> {
    list_windows()
}

struct State {
    panel: Retained<NSPanel>,
    wins: Vec<Win>,
    boxes: Vec<Retained<NSBox>>,
    selected: usize,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Ids das janelas normais visíveis no Space atual, da frente para trás.
/// ponytail: a ordem de empilhamento faz as vezes de MRU; observar ativações só se ela
/// se mostrar errada no uso.
fn z_order() -> Vec<u32> {
    let options = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(options, 0) else { return Vec::new() };
    // SAFETY: CFArray de CFDictionary com chaves CFString é toll-free com NSArray/NSDictionary.
    let list: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast() };
    let number = |dict: &NSDictionary<NSString, AnyObject>, key: &NSString| {
        dict.objectForKey(key).and_then(|v| v.downcast::<NSNumber>().ok()).map(|n| n.intValue())
    };
    list.iter()
        .filter(|w| number(w, ns_string!("kCGWindowLayer")) == Some(0))
        .filter_map(|w| number(&w, ns_string!("kCGWindowNumber")).map(|id| id as u32))
        .collect()
}

/// Posição na lista: visíveis na ordem de empilhamento, depois o resto (minimizadas, ocultas).
fn rank(z: &[u32], id: u32) -> usize {
    z.iter().position(|&z| z == id).unwrap_or(usize::MAX)
}

/// Seleção circular.
fn wrap(selected: usize, delta: isize, len: usize) -> usize {
    (selected as isize + delta).rem_euclid(len as isize) as usize
}

/// Monta a lista na hora do atalho; nada fica vivo entre um uso e outro.
fn list_windows() -> Vec<Win> {
    let z = z_order();
    let cfg = crate::config::get();
    let me = std::process::id() as i32;
    let mut wins: Vec<(usize, Win)> = Vec::new();
    for app in NSWorkspace::sharedWorkspace().runningApplications() {
        let pid = app.processIdentifier();
        // ponytail: só apps com ícone no Dock; apps de barra de menus com janela ficam de fora.
        if pid == me || app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            continue;
        }
        // SAFETY: Create devolve +1.
        let Some(ax_app) = (unsafe { Retained::from_raw(AXUIElementCreateApplication(pid)) }) else {
            continue;
        };
        // Um app travado não pode segurar o alternador (o padrão do sistema são 6 s).
        unsafe { AXUIElementSetMessagingTimeout(&ax_app, 0.2) };
        let Some(windows) = ax_attr(&ax_app, ns_string!("AXWindows"))
            .and_then(|v| v.downcast::<NSArray>().ok())
        else {
            continue;
        };
        let name = app.localizedName().map(|n| n.to_string()).unwrap_or_default();
        for ax in windows.iter() {
            let subrole = ax_string(&ax, ns_string!("AXSubrole"));
            if subrole != "AXStandardWindow" && subrole != "AXDialog" {
                continue; // paletas, popovers etc.
            }
            let mut id = 0;
            unsafe { _AXUIElementGetWindow(&ax, &mut id) };
            let title = ax_string(&ax, ns_string!("AXTitle"));
            let minimized = ax_bool(&ax, ns_string!("AXMinimized"));
            if minimized && !cfg.include_minimized {
                continue;
            }
            let label = match (title.is_empty() || !cfg.show_window_titles, minimized) {
                (true, _) => name.clone(),
                (false, true) => format!("– {title}"),
                (false, false) => title,
            };
            wins.push((rank(&z, id), Win { ax, app: app.clone(), label, minimized }));
        }
    }
    wins.sort_by_key(|(rank, _)| *rank); // estável: empates ficam na ordem em que vieram
    wins.into_iter().map(|(_, w)| w).collect()
}

fn make_panel(mtm: MainThreadMarker) -> Retained<NSPanel> {
    let style = NSWindowStyleMask::Titled
        | NSWindowStyleMask::NonactivatingPanel
        | NSWindowStyleMask::FullSizeContentView;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        mtm.alloc(),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(CELL_W, CELL_H)),
        style,
        NSBackingStoreType::Buffered,
        true, // só cria a superfície de vídeo quando a janela aparece
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setFloatingPanel(true);
    panel.setHidesOnDeactivate(false);
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    panel.setTitlebarAppearsTransparent(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    panel
}

impl State {
    /// Recria as células e ajusta o painel ao número de janelas.
    fn layout(&mut self, mtm: MainThreadMarker) {
        let screen_w = NSScreen::mainScreen(mtm).map_or(1280.0, |s| s.visibleFrame().size.width);
        let cols = (((screen_w - 120.0) / CELL_W) as usize).clamp(1, self.wins.len().max(1));
        let rows = self.wins.len().div_ceil(cols);
        let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));

        self.boxes.clear();
        let content = self.panel.contentView().expect("painel sem contentView");
        content.setSubviews(&NSArray::<NSView>::new());
        self.panel.setContentSize(NSSize::new(
            cols as f64 * CELL_W + 2.0 * PAD,
            rows as f64 * CELL_H + 2.0 * PAD,
        ));
        for (i, win) in self.wins.iter().enumerate() {
            let (col, row) = (i % cols, i / cols);
            let cell = NSBox::initWithFrame(
                mtm.alloc(),
                // AppKit conta o y de baixo para cima; a primeira linha fica no topo.
                rect(PAD + col as f64 * CELL_W, PAD + (rows - 1 - row) as f64 * CELL_H, CELL_W, CELL_H),
            );
            cell.setBoxType(NSBoxType::Custom);
            cell.setTitlePosition(NSTitlePosition::NoTitle);
            cell.setBorderWidth(0.0);
            cell.setCornerRadius(10.0);
            cell.setContentViewMargins(NSSize::new(0.0, 0.0));
            if let Some(icon) = win.app.icon() {
                let image = NSImageView::imageViewWithImage(&icon, mtm);
                image.setFrame(rect((CELL_W - ICON) / 2.0, CELL_H - ICON - 12.0, ICON, ICON));
                cell.addSubview(&image);
            }
            let label = NSTextField::labelWithString(&NSString::from_str(&win.label), mtm);
            label.setFrame(rect(6.0, 10.0, CELL_W - 12.0, 18.0));
            label.setAlignment(NSTextAlignment::Center);
            label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            cell.addSubview(&label);
            content.addSubview(&cell);
            self.boxes.push(cell);
        }
        // center() usa a tela onde o painel já estava; aqui vai para a tela em uso.
        match NSScreen::mainScreen(mtm) {
            Some(screen) => {
                let (v, size) = (screen.visibleFrame(), self.panel.frame().size);
                self.panel.setFrameOrigin(NSPoint::new(
                    v.origin.x + (v.size.width - size.width) / 2.0,
                    v.origin.y + (v.size.height - size.height) / 2.0,
                ));
            }
            None => self.panel.center(),
        }
        self.highlight();
    }

    fn highlight(&self) {
        for (i, cell) in self.boxes.iter().enumerate() {
            let color = if i == self.selected {
                NSColor::unemphasizedSelectedContentBackgroundColor()
            } else {
                NSColor::clearColor()
            };
            cell.setFillColor(&color);
        }
    }

    fn finish(&mut self) {
        self.panel.orderOut(None);
        self.focus();
        self.wins.clear(); // solta os AXUIElement até o próximo uso
    }

    fn focus(&self) {
        if let Some(win) = self.wins.get(self.selected) {
            win.focus();
        }
    }
}

pub fn is_open() -> bool {
    STATE.with_borrow(|s| s.as_ref().is_some_and(|s| s.panel.isVisible()))
}

/// ⌥ Tab (+1) ou ⌥ ⇧ Tab (-1). Abre o painel se estiver fechado.
pub fn step(delta: isize) {
    let mtm = MainThreadMarker::new().expect("o event tap roda na thread principal");
    STATE.with_borrow_mut(|state| {
        let state = state.get_or_insert_with(|| State {
            panel: make_panel(mtm),
            wins: Vec::new(),
            boxes: Vec::new(),
            selected: 0,
        });
        if !state.panel.isVisible() {
            state.wins = list_windows();
            if state.wins.is_empty() {
                return;
            }
            state.selected = 0; // a janela em uso; o primeiro passo cai na anterior
            state.layout(mtm);
            // Não vira janela-chave: as teclas chegam pelo event tap.
            state.panel.orderFrontRegardless();
        }
        state.selected = wrap(state.selected, delta, state.wins.len());
        state.highlight();
        // Se a listagem demorou (app travado), o ⌥ pode ter sido solto sem o tap ver.
        if !mods_held() {
            state.finish();
        }
    });
}

fn mods_held() -> bool {
    CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState)
        .contains(crate::config::get().switcher_hotkey.mods)
}

/// Soltou o ⌥: fecha o painel e foca a janela selecionada.
pub fn commit() {
    STATE.with_borrow_mut(|state| {
        if let Some(state) = state {
            state.finish();
        }
    });
}

/// O tap ficou desligado um tempo: confirma se o ⌥ foi solto nesse intervalo.
pub fn resync() {
    if is_open() && !mods_held() {
        commit();
    }
}

/// Teclas com o painel aberto: Esc cancela, ← → navegam, Q encerra o app, W fecha, M minimiza.
pub fn key(keycode: i64) {
    let mtm = MainThreadMarker::new().expect("o event tap roda na thread principal");
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else { return };
        let Some(win) = state.wins.get(state.selected) else { return };
        match keycode {
            KEY_ESC => {
                state.panel.orderOut(None);
                state.wins.clear();
                return;
            }
            KEY_LEFT | KEY_RIGHT => {
                let delta = if keycode == KEY_LEFT { -1 } else { 1 };
                state.selected = wrap(state.selected, delta, state.wins.len());
                state.highlight();
                return;
            }
            KEY_Q => {
                win.app.terminate(); // pedido normal de sair; o app ainda pode perguntar se salva
                let pid = win.app.processIdentifier();
                state.wins.retain(|w| w.app.processIdentifier() != pid);
            }
            KEY_W => {
                if let Some(button) = ax_attr(&win.ax, ns_string!("AXCloseButton")) {
                    unsafe { AXUIElementPerformAction(&button, ns_string!("AXPress")) };
                }
                state.wins.remove(state.selected);
            }
            KEY_M => {
                ax_set_bool(&win.ax, ns_string!("AXMinimized"), true);
                state.wins[state.selected].minimized = true;
                return;
            }
            _ => return,
        }
        if state.wins.is_empty() {
            state.panel.orderOut(None);
            return;
        }
        state.selected = state.selected.min(state.wins.len() - 1);
        state.layout(mtm);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordem_e_selecao_circular() {
        let z = [30, 10, 20];
        let mut ids = [20, 99, 10, 30]; // 99 não está visível (minimizada)
        ids.sort_by_key(|&id| rank(&z, id));
        assert_eq!(ids, [30, 10, 20, 99]);

        assert_eq!(wrap(0, 1, 3), 1);
        assert_eq!(wrap(2, 1, 3), 0);
        assert_eq!(wrap(0, -1, 3), 2);
        assert_eq!(wrap(0, 1, 1), 0);
    }
}
