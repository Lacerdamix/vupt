//! Configuração: `~/.config/vupt/config.toml`, lida uma vez na partida.
//! ponytail: leitor próprio do pedaço de TOML que o arquivo usa (seções, `chave = valor`,
//! listas em uma linha), sem serde + toml. Trocar pelos crates se o arquivo ganhar tabelas
//! aninhadas ou listas em várias linhas.

use std::cell::Cell;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::OnceLock;

use objc2_core_graphics::CGEventFlags;

/// O arquivo criado na primeira execução; também é a fonte dos valores padrão.
const DEFAULT: &str = r#"# Vupt. Reinicie o app depois de editar.

[clipboard]
enabled = true
hotkey = "cmd+shift+v"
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
}

pub struct Config {
    pub clipboard_enabled: bool,
    pub clipboard_hotkey: Hotkey,
    pub max_items: usize,
    pub poll_secs: f64,
    pub ignore_apps: Vec<String>,
    pub ignore_concealed: bool,
    pub switcher_enabled: bool,
    pub switcher_hotkey: Hotkey,
    pub include_minimized: bool,
    pub show_window_titles: bool,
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
            max_items: number("clipboard.max_items").max(1),
            // Piso de 100 ms: abaixo disso é só CPU gasta.
            poll_secs: number("clipboard.poll_ms").max(100) as f64 / 1000.0,
            ignore_apps: get(&user, &default, "clipboard.ignore_apps", &bad, list),
            ignore_concealed: flag("clipboard.ignore_concealed"),
            switcher_enabled: flag("switcher.enabled"),
            switcher_hotkey: get(&user, &default, "switcher.hotkey", &bad, switcher_hotkey),
            include_minimized: flag("switcher.include_minimized"),
            show_window_titles: flag("switcher.show_window_titles"),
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

/// Liga ou desliga o abrir no login agora e grava a escolha no config.toml,
/// trocando só a linha `launch_at_login` (o resto do arquivo fica como o dono deixou).
pub fn set_login_item(on: bool) {
    let path = home().join(".config/vupt/config.toml");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let line = format!("launch_at_login = {on}");
        let mut found = false;
        let mut lines: Vec<String> = text
            .lines()
            .map(|l| {
                if l.trim_start().starts_with("launch_at_login") {
                    found = true;
                    line.clone()
                } else {
                    l.to_string()
                }
            })
            .collect();
        if !found {
            lines.push("[general]".to_string());
            lines.push(line);
        }
        if let Err(e) = std::fs::write(&path, lines.join("\n") + "\n") {
            eprintln!("vupt: não deu para gravar {}: {e}", path.display());
        }
    }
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
}
