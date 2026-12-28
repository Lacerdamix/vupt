//! Configuração: `~/.config/vupt/config.toml`, lida uma vez na partida.
//! ponytail: leitor próprio do pedaço de TOML que o arquivo usa (seções, `chave = valor`,
//! listas em uma linha), sem serde + toml. Trocar pelos crates se o arquivo ganhar tabelas
//! aninhadas ou listas em várias linhas.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use objc2_core_graphics::CGEventFlags;

/// O arquivo criado na primeira execução; também é a fonte dos valores padrão.
const DEFAULT: &str = r#"# Vupt. Reinicie o app depois de editar.

[clipboard]
enabled = true
hotkey = "cmd+shift+v"
# Cola o que está copiado só como texto, sem formatação.
plain_hotkey = "cmd+alt+shift+v"
max_items = 200
poll_ms = 400
# Apps cujas cópias nunca entram no histórico (bundle id).
ignore_apps = ["com.lastpass.LastPass", "com.apple.keychainaccess", "com.1password.1password", "com.bitwarden.desktop"]
# Respeita a marca de "segredo" que gerenciadores de senha põem no que copiam.
ignore_concealed = true

[switcher]
enabled = true
hotkey = "alt+tab"
include_minimized = true
show_window_titles = true

# Busca que abre apps, troca de janela, cola do histórico e faz ações do Vupt.
[palette]
enabled = true
hotkey = "cmd+shift+k"

# Arruma a janela em uso: ⌃⌥ com as setas (metades, tela cheia, outra tela).
[windows]
enabled = true

[general]
launch_at_login = false
"#;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hotkey {
    pub keycode: i64,
    pub mods: CGEventFlags,
}

impl Hotkey {
    /// Como o atalho aparece na tela: "⌘⇧V".
    pub fn text(&self) -> String {
        let mut text = String::new();
        for (flag, symbol) in [
            (CGEventFlags::MaskControl, '⌃'),
            (CGEventFlags::MaskAlternate, '⌥'),
            (CGEventFlags::MaskShift, '⇧'),
            (CGEventFlags::MaskCommand, '⌘'),
        ] {
            if self.mods.contains(flag) {
                text.push(symbol);
            }
        }
        let key = KEYS.iter().find(|(_, code)| *code == self.keycode).map_or("?", |(name, _)| name);
        text + &match key {
            "tab" => "Tab".to_string(),
            "space" => "Espaço".to_string(),
            key => key.to_uppercase(),
        }
    }

    /// Como o atalho é escrito no config.toml: `"cmd+shift+v"`. `None` se a tecla não tem nome.
    fn toml(&self) -> Option<String> {
        let key = KEYS.iter().find(|(_, code)| *code == self.keycode)?.0;
        let mut parts: Vec<&str> = [
            (CGEventFlags::MaskControl, "ctrl"),
            (CGEventFlags::MaskAlternate, "alt"),
            (CGEventFlags::MaskShift, "shift"),
            (CGEventFlags::MaskCommand, "cmd"),
        ]
        .iter()
        .filter(|(flag, _)| self.mods.contains(*flag))
        .map(|(_, name)| *name)
        .collect();
        parts.push(key);
        Some(format!("\"{}\"", parts.join("+")))
    }
}

/// Qual atalho, em `hotkey_of` e `set_hotkey`.
pub const HOT_CLIP: usize = 0;
pub const HOT_SWITCH: usize = 1;
pub const HOT_PALETTE: usize = 2;
pub const HOT_PLAIN: usize = 3;
/// Onde cada um mora no config.toml, na ordem de `HOT_*`.
const HOT_KEYS: [(&str, &str); 4] =
    [("clipboard", "hotkey"), ("switcher", "hotkey"), ("palette", "hotkey"), ("clipboard", "plain_hotkey")];

/// Os atalhos em uso: começam nos do config.toml e mudam pelo painel, sem reiniciar.
static HOTKEYS: Mutex<Option<[Hotkey; 4]>> = Mutex::new(None);

fn with_hotkeys<T>(f: impl FnOnce(&mut [Hotkey; 4]) -> T) -> T {
    f(HOTKEYS.lock().unwrap().get_or_insert_with(|| {
        let c = get();
        [c.clipboard_hotkey, c.switcher_hotkey, c.palette_hotkey, c.plain_hotkey]
    }))
}

pub fn hotkey_of(which: usize) -> Hotkey {
    with_hotkeys(|keys| keys[which])
}

/// O atalho serve? Devolve como ele fica no config.toml, ou o motivo para mostrar à pessoa.
fn check_hotkey(which: usize, new: Hotkey, others: &[Hotkey]) -> Result<String, &'static str> {
    let strong = CGEventFlags::MaskCommand | CGEventFlags::MaskAlternate | CGEventFlags::MaskControl;
    // O alternador ignora o ⇧, então ⌥Tab e ⌥⇧Tab são o mesmo atalho para ele.
    let no_shift = |h: Hotkey| (h.keycode, h.mods.difference(CGEventFlags::MaskShift));
    if new.mods.intersection(strong).is_empty() {
        return Err("Segure ⌘, ⌥ ou ⌃ junto com a tecla.");
    }
    if which == HOT_SWITCH && new.mods.contains(CGEventFlags::MaskShift) {
        return Err("No alternador o ⇧ inverte o sentido: escolha um atalho sem ele.");
    }
    if others.iter().any(|other| no_shift(new) == no_shift(*other)) {
        return Err("O Vupt já usa esse atalho em outra função.");
    }
    new.toml().ok_or("Essa tecla não serve: use letra, número, Tab ou Espaço.")
}

/// Troca o atalho agora e grava no config.toml. O erro é o texto para a pessoa.
/// ponytail: não confere atalhos do sistema nem de outros apps (⌘C, ⌘Espaço); quem escolhe
/// um desses troca de novo pelo painel.
pub fn set_hotkey(which: usize, new: Hotkey) -> Result<(), &'static str> {
    let others: Vec<Hotkey> = (0..HOT_KEYS.len()).filter(|i| *i != which).map(hotkey_of).collect();
    let value = check_hotkey(which, new, &others)?;
    let (section, key) = HOT_KEYS[which];
    if !save(section, key, &value) {
        return Err("Não deu para gravar o config.toml.");
    }
    with_hotkeys(|keys| keys[which] = new);
    Ok(())
}

pub struct Config {
    pub clipboard_enabled: bool,
    /// O da partida; o em uso vem de `hotkey_of`.
    clipboard_hotkey: Hotkey,
    plain_hotkey: Hotkey,
    pub max_items: usize,
    pub poll_secs: f64,
    pub ignore_apps: Vec<String>,
    pub ignore_concealed: bool,
    pub switcher_enabled: bool,
    switcher_hotkey: Hotkey,
    pub include_minimized: bool,
    pub show_window_titles: bool,
    pub palette_enabled: bool,
    palette_hotkey: Hotkey,
    pub arrange_enabled: bool,
    pub launch_at_login: bool,
    /// Algo no arquivo não foi entendido. O clipboard fica desligado: sem saber o que o
    /// dono pediu (apps ignorados, desligar a captura), não se guarda nada.
    pub config_error: bool,
}

pub fn get() -> &'static Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let path = home().join(".config/vupt/config.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => Config::from_toml(&text),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                // Primeira execução: deixa o arquivo pronto para editar, sem nunca
                // passar por cima de um que já exista.
                let _ = std::fs::create_dir_all(path.parent().unwrap());
                if let Ok(mut file) = OpenOptions::new().write(true).create_new(true).open(&path) {
                    let _ = file.write_all(DEFAULT.as_bytes());
                }
                Config::from_toml("")
            }
            Err(e) => {
                // Arquivo existe mas não dá para ler: não se sabe o que o dono pediu.
                eprintln!("vupt: config: não deu para ler {}: {e}", path.display());
                Config { clipboard_enabled: false, config_error: true, ..Config::from_toml("") }
            }
        }
    })
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME não definido"))
}

/// `seção.chave` → valor cru. `bad` marca linha que não foi entendida.
fn parse(text: &str, bad: &Cell<bool>) -> HashMap<String, String> {
    let mut section = String::new();
    let mut map = HashMap::new();
    for line in text.lines() {
        // Corta o comentário, menos quando o # está dentro de aspas.
        let mut in_str = false;
        let end = line
            .char_indices()
            .find(|&(_, c)| {
                in_str ^= c == '"';
                c == '#' && !in_str
            })
            .map_or(line.len(), |(i, _)| i);
        let line = line[..end].trim();
        if let Some((key, value)) = line.split_once('=') {
            map.insert(format!("{section}.{}", key.trim()), value.trim().to_string());
        } else if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_string();
        } else if !line.is_empty() {
            eprintln!("vupt: config: linha não entendida: {line}");
            bad.set(true);
        }
    }
    map
}

fn string(v: &str) -> Option<String> {
    v.strip_prefix('"')?.strip_suffix('"').map(str::to_string)
}

fn list(v: &str) -> Option<Vec<String>> {
    let inner = v.strip_prefix('[')?.strip_suffix(']')?;
    inner.split(',').map(str::trim).filter(|s| !s.is_empty()).map(string).collect()
}

/// Códigos de tecla física (layout ANSI; as letras ficam no mesmo lugar no ABNT2).
const KEYS: &[(&str, i64)] = &[
    ("a", 0), ("s", 1), ("d", 2), ("f", 3), ("h", 4), ("g", 5), ("z", 6), ("x", 7), ("c", 8),
    ("v", 9), ("b", 11), ("q", 12), ("w", 13), ("e", 14), ("r", 15), ("y", 16), ("t", 17),
    ("1", 18), ("2", 19), ("3", 20), ("4", 21), ("6", 22), ("5", 23), ("9", 25), ("7", 26),
    ("8", 28), ("0", 29), ("o", 31), ("u", 32), ("i", 34), ("p", 35), ("l", 37), ("j", 38),
    ("k", 40), ("n", 45), ("m", 46), ("tab", 48), ("space", 49), ("`", 50),
];

/// `"cmd+shift+v"`. Sem modificador não vale: engoliria uma tecla comum em todo o sistema.
fn hotkey(v: &str) -> Option<Hotkey> {
    let mut mods = CGEventFlags::empty();
    let mut keycode = None;
    for part in string(v)?.split('+') {
        match part.trim().to_lowercase().as_str() {
            "cmd" | "command" => mods |= CGEventFlags::MaskCommand,
            "shift" => mods |= CGEventFlags::MaskShift,
            "alt" | "opt" | "option" => mods |= CGEventFlags::MaskAlternate,
            "ctrl" | "control" => mods |= CGEventFlags::MaskControl,
            key => keycode = Some(KEYS.iter().find(|(name, _)| *name == key)?.1),
        }
    }
    (!mods.is_empty()).then_some(Hotkey { keycode: keycode?, mods })
}

/// No alternador o ⇧ inverte o sentido, então não pode fazer parte do atalho.
fn switcher_hotkey(v: &str) -> Option<Hotkey> {
    hotkey(v).filter(|h| !h.mods.contains(CGEventFlags::MaskShift))
}

impl Config {
    fn from_toml(text: &str) -> Config {
        let bad = Cell::new(false);
        let (user, default) = (parse(text, &bad), parse(DEFAULT, &Cell::new(false)));
        for key in user.keys().filter(|k| !default.contains_key(*k)) {
            eprintln!("vupt: config: chave desconhecida: {key}");
            bad.set(true);
        }
        // Valor ausente cai no padrão; valor inválido também, mas marca o erro.
        fn get<T>(
            user: &HashMap<String, String>,
            default: &HashMap<String, String>,
            key: &str,
            bad: &Cell<bool>,
            read: impl Fn(&str) -> Option<T>,
        ) -> T {
            user.get(key)
                .and_then(|v| {
                    let value = read(v);
                    if value.is_none() {
                        eprintln!("vupt: config: valor inválido em {key}: {v}");
                        bad.set(true);
                    }
                    value
                })
                .unwrap_or_else(|| read(&default[key]).expect("padrão válido"))
        }
        let flag = |key| get(&user, &default, key, &bad, |v| v.parse::<bool>().ok());
        let number = |key| get(&user, &default, key, &bad, |v| v.parse::<usize>().ok());
        let mut config = Config {
            clipboard_enabled: flag("clipboard.enabled"),
            clipboard_hotkey: get(&user, &default, "clipboard.hotkey", &bad, hotkey),
            plain_hotkey: get(&user, &default, "clipboard.plain_hotkey", &bad, hotkey),
            max_items: number("clipboard.max_items").max(1),
            // Piso de 100 ms: abaixo disso é só CPU gasta.
            poll_secs: number("clipboard.poll_ms").max(100) as f64 / 1000.0,
            ignore_apps: get(&user, &default, "clipboard.ignore_apps", &bad, list),
            ignore_concealed: flag("clipboard.ignore_concealed"),
            switcher_enabled: flag("switcher.enabled"),
            switcher_hotkey: get(&user, &default, "switcher.hotkey", &bad, switcher_hotkey),
            include_minimized: flag("switcher.include_minimized"),
            show_window_titles: flag("switcher.show_window_titles"),
            palette_enabled: flag("palette.enabled"),
            palette_hotkey: get(&user, &default, "palette.hotkey", &bad, hotkey),
            arrange_enabled: flag("windows.enabled"),
            launch_at_login: flag("general.launch_at_login"),
            config_error: false,
        };
        if bad.get() {
            config.config_error = true;
            config.clipboard_enabled = false;
        }
        config
    }
}

fn agent_path() -> PathBuf {
    home().join("Library/LaunchAgents/com.lacerdamix.vupt.plist")
}

/// O Vupt está marcado para abrir no login?
pub fn login_item() -> bool {
    agent_path().exists()
}

/// O texto do config com `chave = valor` trocado dentro da seção; o resto fica como o dono
/// deixou. Se a chave não existe, entra no fim, com a seção de novo.
fn with_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let line = format!("{key} = {value}");
    let (mut current, mut found) = ("", false);
    let mut lines: Vec<String> = Vec::new();
    for l in text.lines() {
        let t = l.trim();
        if let Some(name) = t.strip_prefix('[').and_then(|t| t.split(']').next()) {
            current = name.trim();
        } else if current == section && !found && t.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
            found = true;
            lines.push(line.clone());
            continue;
        }
        lines.push(l.to_string());
    }
    if !found {
        lines.push(format!("[{section}]"));
        lines.push(line);
    }
    lines.join("\n") + "\n"
}

/// Grava uma escolha feita pelo painel no config.toml. `false` se não deu.
fn save(section: &str, key: &str, value: &str) -> bool {
    let path = home().join(".config/vupt/config.toml");
    let Ok(text) = std::fs::read_to_string(&path) else { return false };
    match std::fs::write(&path, with_value(&text, section, key, value)) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("vupt: não deu para gravar {}: {e}", path.display());
            false
        }
    }
}

/// Liga ou desliga o abrir no login agora e grava a escolha no config.toml.
pub fn set_login_item(on: bool) {
    save("general", "launch_at_login", &on.to_string());
    write_login_item(on);
}

pub fn sync_login_item() {
    write_login_item(get().launch_at_login);
}

/// Cria ou remove o LaunchAgent. Vale a partir do próximo login.
/// ponytail: LaunchAgent em vez de SMAppService: funciona com ou sem o .app e não pede
/// outro crate. O caminho gravado é o do executável atual, então rode a partir de /Applications.
fn write_login_item(on: bool) {
    let path = agent_path();
    if !on {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = exe.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>com.lacerdamix.vupt</string>
<key>ProgramArguments</key><array><string>{exe}</string><string>--background</string></array>
<key>RunAtLoad</key><true/>
</dict></plist>
"#
    );
    if std::fs::read_to_string(&path).is_ok_and(|old| old == plist) {
        return;
    }
    let _ = std::fs::create_dir_all(path.parent().unwrap());
    if let Err(e) = std::fs::write(&path, plist) {
        eprintln!("vupt: não deu para gravar {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padrao_sobreposicao_e_valores_invalidos() {
        let c = Config::from_toml("");
        assert_eq!(c.max_items, 200);
        assert_eq!(c.clipboard_hotkey, Hotkey {
            keycode: 9,
            mods: CGEventFlags::MaskCommand | CGEventFlags::MaskShift,
        });
        assert_eq!(c.switcher_hotkey, Hotkey { keycode: 48, mods: CGEventFlags::MaskAlternate });
        assert_eq!(c.ignore_apps.len(), 4);
        assert!(!c.launch_at_login);
        assert!(c.clipboard_enabled && !c.config_error);

        let c = Config::from_toml(
            "[clipboard]\nmax_items = 50 # comentário\nignore_apps = [\"a.b\", \"c#d\"]\n\
             hotkey = \"v\"\npoll_ms = 1\n[switcher]\nhotkey = \"Cmd+Tab\"\nenabled = talvez\n",
        );
        assert_eq!(c.max_items, 50);
        assert_eq!(c.ignore_apps, ["a.b", "c#d"]);
        assert_eq!(c.clipboard_hotkey.keycode, 9); // sem modificador: fica o padrão
        assert_eq!(c.poll_secs, 0.1);
        assert_eq!(c.switcher_hotkey, Hotkey { keycode: 48, mods: CGEventFlags::MaskCommand });
        assert!(c.switcher_enabled); // "talvez" não é bool
        assert!(c.config_error && !c.clipboard_enabled); // erro no arquivo: não captura

        // Lista em várias linhas não é entendida: melhor desligar do que ignorar a lista.
        let c = Config::from_toml("[clipboard]\nignore_apps = [\n\"a.b\",\n]\n");
        assert!(c.config_error && !c.clipboard_enabled);
        assert!(!Config::from_toml("[clipboard]\nmax_items = 9\n").config_error);
        assert!(switcher_hotkey("\"alt+shift+tab\"").is_none());
    }

    #[test]
    fn atalho_trocado_pelo_painel() {
        let (cmd, alt, shift) = (CGEventFlags::MaskCommand, CGEventFlags::MaskAlternate, CGEventFlags::MaskShift);
        let key = |keycode, mods| Hotkey { keycode, mods };
        let (clip, tab) = (key(9, cmd | shift), key(48, alt));
        assert_eq!(check_hotkey(HOT_CLIP, key(11, cmd | shift), &[tab]).unwrap(), "\"shift+cmd+b\"");
        // O que o painel grava, o leitor entende de volta.
        assert_eq!(hotkey(&check_hotkey(HOT_SWITCH, key(50, alt), &[clip]).unwrap()), Some(key(50, alt)));
        assert!(check_hotkey(HOT_CLIP, key(9, shift), &[tab]).is_err()); // só ⇧: engoliria o V maiúsculo
        assert!(check_hotkey(HOT_SWITCH, key(48, alt | shift), &[clip]).is_err());
        assert!(check_hotkey(HOT_CLIP, key(48, alt | shift), &[tab]).is_err()); // o alternador pegaria antes
        assert!(check_hotkey(HOT_SWITCH, key(9, cmd), &[clip]).is_err());
        assert!(check_hotkey(HOT_CLIP, key(122, cmd), &[tab]).is_err()); // F1 não tem nome no arquivo

        let text = "# meu\n[clipboard]\nhotkey = \"cmd+shift+v\" # antigo\nmax_items = 9\n[switcher] # x\nhotkey = \"alt+tab\"\n";
        let out = with_value(text, "switcher", "hotkey", "\"alt+`\"");
        assert_eq!(out, text.replace("\"alt+tab\"", "\"alt+`\""));
        let c = Config::from_toml(&with_value(&out, "general", "launch_at_login", "true"));
        assert!(c.launch_at_login && !c.config_error && c.max_items == 9);
        assert_eq!((c.clipboard_hotkey, c.switcher_hotkey), (clip, key(50, alt)));
    }
}
