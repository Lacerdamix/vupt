//! Alternador de janelas (⌥ Tab): lista por uso recente, grade com ícone + título, foco ao soltar o ⌥.
//! Sem miniaturas, para não precisar de Gravação de Tela.

use std::cell::RefCell;
use std::ffi::c_void;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua,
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

use crate::window::{color, frost, CLOUD, VOLT};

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
    fn AXValueCreate(ty: u32, value: *const c_void) -> *mut AnyObject;
    fn AXValueGetValue(value: &AnyObject, ty: u32, out: *mut c_void) -> bool;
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

/// Para onde vai a janela em uso.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Left,
    Right,
    Full,
    NextScreen,
}

/// Dois números seguidos: um CGPoint (tipo 1 do AXValue) ou um CGSize (tipo 2).
fn ax_pair(el: &AnyObject, name: &NSString, ty: u32) -> Option<[f64; 2]> {
    let value = ax_attr(el, name)?;
    let mut out = [0.0f64; 2];
    // SAFETY: CGPoint e CGSize são dois CGFloat (f64) seguidos; o tipo errado devolve `false`.
    unsafe { AXValueGetValue(&value, ty, out.as_mut_ptr().cast()) }.then_some(out)
}

fn ax_set_pair(el: &AnyObject, name: &NSString, ty: u32, value: [f64; 2]) {
    // SAFETY: como em `ax_pair`; Create devolve +1.
    unsafe {
        if let Some(value) = Retained::from_raw(AXValueCreate(ty, value.as_ptr().cast())) {
            AXUIElementSetAttributeValue(el, name, &value);
        }
    }
}

/// O novo lugar da janela, como `[x, y, largura, altura]` com o y para baixo. `screens` são as
/// áreas livres (sem barra de menus e Dock). Em outra tela a janela guarda a proporção que tinha.
fn placed(place: Place, win: [f64; 4], screens: &[[f64; 4]]) -> Option<[f64; 4]> {
    let overlap = |s: &[f64; 4]| {
        let side = |i: usize| ((win[i] + win[i + 2]).min(s[i] + s[i + 2]) - win[i].max(s[i])).max(0.0);
        side(0) * side(1)
    };
    let current = (0..screens.len()).max_by(|a, b| overlap(&screens[*a]).total_cmp(&overlap(&screens[*b])))?;
    let [x, y, w, h] = screens[current];
    let half = (w / 2.0).floor();
    Some(match place {
        Place::Left => [x, y, half, h],
        Place::Right => [x + half, y, w - half, h],
        Place::Full => [x, y, w, h],
        Place::NextScreen => {
            if screens.len() < 2 {
                return None;
            }
            let to = screens[(current + 1) % screens.len()];
            let mut out = [0.0; 4];
            for i in 0..2 {
                let (from_len, to_len) = (screens[current][i + 2], to[i + 2]);
                let len = (win[i + 2] / from_len).min(1.0) * to_len;
                let offset = (win[i] - screens[current][i]) / from_len * to_len;
                out[i] = (to[i] + offset.clamp(0.0, to_len - len)).round();
                out[i + 2] = len.round();
            }
            out
        }
    })
}

/// Arruma a janela em uso. Precisa de Acessibilidade; sem ela, ou em tela cheia nativa, nada muda.
pub fn arrange(place: Place) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let front = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|app| app.processIdentifier())
        .filter(|pid| *pid != std::process::id() as i32)
        // SAFETY: Create devolve +1.
        .and_then(|pid| unsafe { Retained::from_raw(AXUIElementCreateApplication(pid)) })
        .and_then(|app| {
            unsafe { AXUIElementSetMessagingTimeout(&app, 0.5) };
            ax_attr(&app, ns_string!("AXFocusedWindow"))
        });
    // Com o painel do Vupt na frente, vale a janela logo atrás dele.
    let Some(ax) = front.or_else(|| list_windows().into_iter().find(|w| !w.minimized).map(|w| w.ax)) else { return };
    if ax_bool(&ax, ns_string!("AXFullScreen")) {
        return;
    }
    let (at, size) = (ns_string!("AXPosition"), ns_string!("AXSize"));
    let (Some([x, y]), Some([w, h])) = (ax_pair(&ax, at, 1), ax_pair(&ax, size, 2)) else { return };
    // O AppKit conta o y de baixo para cima a partir da primeira tela; a Acessibilidade, de cima.
    let all = NSScreen::screens(mtm);
    let Some(top) = all.iter().next().map(|s| s.frame().size.height) else { return };
    let screens: Vec<[f64; 4]> = all
        .iter()
        .map(|s| s.visibleFrame())
        .map(|f| [f.origin.x, top - f.origin.y - f.size.height, f.size.width, f.size.height])
        .collect();
    let Some([x, y, w, h]) = placed(place, [x, y, w, h], &screens) else { return };
    // O tamanho vai duas vezes: na primeira o macOS ainda pode limitar pela tela de onde ela sai.
    ax_set_pair(&ax, size, 2, [w, h]);
    ax_set_pair(&ax, at, 1, [x, y]);
    ax_set_pair(&ax, size, 2, [w, h]);
}

/// As janelas abertas, da mais recente para a mais antiga. Precisa de Acessibilidade.
pub fn windows() -> Vec<Win> {
    list_windows()
}

struct State {
    panel: Retained<NSPanel>,
    wins: Vec<Win>,
    /// Célula e nome de cada janela.
    boxes: Vec<(Retained<NSBox>, Retained<NSTextField>)>,
    selected: usize,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Janelas normais visíveis no Space atual, da frente para trás: o id e o pid do dono.
/// ponytail: a ordem de empilhamento faz as vezes de MRU; observar ativações só se ela
/// se mostrar errada no uso.
fn on_screen() -> (Vec<u32>, Vec<i32>) {
    let options = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(options, 0) else { return Default::default() };
    // SAFETY: CFArray de CFDictionary com chaves CFString é toll-free com NSArray/NSDictionary.
    let list: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*CFRetained::as_ptr(&list).as_ptr().cast() };
    let number = |dict: &NSDictionary<NSString, AnyObject>, key: &NSString| {
        dict.objectForKey(key).and_then(|v| v.downcast::<NSNumber>().ok()).map(|n| n.intValue())
    };
    list.iter()
        .filter(|w| number(w, ns_string!("kCGWindowLayer")) == Some(0))
        .filter_map(|w| Some((number(&w, ns_string!("kCGWindowNumber"))? as u32, number(&w, ns_string!("kCGWindowOwnerPID"))?)))
        .unzip()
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
    let (z, pids) = on_screen();
    let cfg = crate::config::get();
    let me = std::process::id() as i32;
    let mut wins: Vec<(usize, Win)> = Vec::new();
    for app in NSWorkspace::sharedWorkspace().runningApplications() {
        let pid = app.processIdentifier();
        // App de barra de menus só entra com janela normal à vista: perguntar à Acessibilidade
        // de cada agente em segundo plano custaria caro a cada ⌥Tab.
        // ponytail: janela minimizada de app sem Dock não aparece; guardar os pids se fizer falta.
        let policy = app.activationPolicy();
        let listed = policy == NSApplicationActivationPolicy::Regular
            || (policy == NSApplicationActivationPolicy::Accessory && pids.contains(&pid));
        if pid == me || !listed {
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
        // Só cria a superfície de vídeo quando a janela aparece (a conferência desenha sem mostrar).
        std::env::var_os("VUPT_SNAPSHOT").is_none(),
    );
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setFloatingPanel(true);
    panel.setHidesOnDeactivate(false);
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    panel.setTitlebarAppearsTransparent(true);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    // A cara do painel principal: escuro, com desfoque.
    panel.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());
    frost(mtm, &panel);
    panel
}

impl State {
    /// Recria as células e ajusta o painel ao número de janelas.
    fn layout(&mut self, mtm: MainThreadMarker) {
        let screen_w = NSScreen::mainScreen(mtm).map_or(1280.0, |s| s.visibleFrame().size.width);
        let cols = (((screen_w - 120.0) / CELL_W) as usize).clamp(1, self.wins.len().max(1));
        let rows = self.wins.len().div_ceil(cols);
        let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));

        // Só as células saem; o fundo do painel fica.
        for (cell, _) in self.boxes.drain(..) {
            cell.removeFromSuperview();
        }
        let content = self.panel.contentView().expect("painel sem contentView");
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
            self.boxes.push((cell, label));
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
        for (i, (cell, label)) in self.boxes.iter().enumerate() {
            let on = i == self.selected;
            let fill = if on { color(VOLT, 0.16) } else { NSColor::clearColor() };
            cell.setFillColor(&fill);
            label.setTextColor(Some(&color(if on { VOLT } else { CLOUD }, 1.0)));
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

/// Só para a imagem de conferência: a grade com os apps abertos, sem pedir Acessibilidade.
pub fn snapshot_view(mtm: MainThreadMarker) -> Option<Retained<NSView>> {
    let wins: Vec<Win> = NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
        .take(6)
        .map(|app| Win {
            ax: Retained::into_super(NSObject::new()),
            label: app.localizedName().map(|n| n.to_string()).unwrap_or_default(),
            app,
            minimized: false,
        })
        .collect();
    let mut state = State { panel: make_panel(mtm), wins, boxes: Vec::new(), selected: 1 };
    state.layout(mtm);
    let view = state.panel.contentView();
    STATE.set(Some(state));
    view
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
        .contains(crate::config::hotkey_of(crate::config::HOT_SWITCH).mods)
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
    fn janela_arrumada_na_tela_certa() {
        let screens = [[0.0, 30.0, 1000.0, 900.0], [1000.0, 0.0, 2000.0, 1800.0]];
        let win = [100.0, 120.0, 500.0, 450.0];
        assert_eq!(placed(Place::Left, win, &screens), Some([0.0, 30.0, 500.0, 900.0]));
        assert_eq!(placed(Place::Right, win, &screens), Some([500.0, 30.0, 500.0, 900.0]));
        assert_eq!(placed(Place::Full, [1500.0, 10.0, 50.0, 50.0], &screens), Some(screens[1]));
        // Mesma proporção na outra tela, e de volta ao mesmo lugar.
        let there = placed(Place::NextScreen, win, &screens).unwrap();
        assert_eq!(there, [1200.0, 180.0, 1000.0, 900.0]);
        assert_eq!(placed(Place::NextScreen, there, &screens), Some(win));
        assert_eq!(placed(Place::NextScreen, win, &screens[..1]), None);
        // Maior que a tela e fora da borda: cabe na outra.
        assert_eq!(placed(Place::NextScreen, [-50.0, 30.0, 1200.0, 900.0], &screens), Some(screens[1]));
    }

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
