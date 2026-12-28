//! Leitura de memória e processos, só enquanto a janela principal está aberta.
//! ponytail: usa `vm_stat` e `ps` do sistema em vez de declarar as chamadas Mach à mão;
//! trocar por host_statistics64/proc_pidinfo se os ~15 ms por leitura incomodarem.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Bytes.
#[derive(Debug, PartialEq)]
pub struct Mem {
    pub app: u64,
    pub wired: u64,
    pub compressed: u64,
}

impl Mem {
    pub fn used(&self) -> u64 {
        self.app + self.wired + self.compressed
    }
}

#[derive(Debug, PartialEq)]
pub struct Proc {
    pub pid: i32,
    pub name: String,
    pub rss: u64,
    pub cpu: String,
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    String::from_utf8(out.stdout).ok()
}

/// Mesma conta do Monitor de Atividade: memória de apps + residente + comprimida.
pub fn parse_vm_stat(out: &str) -> Option<Mem> {
    let page: u64 = out.split("page size of ").nth(1)?.split(' ').next()?.parse().ok()?;
    let pages = |key: &str| -> Option<u64> {
        let line = out.lines().find(|l| l.starts_with(key))?;
        line.rsplit(' ').next()?.trim_end_matches('.').parse().ok()
    };
    Some(Mem {
        app: pages("Anonymous pages")?.saturating_sub(pages("Pages purgeable")?) * page,
        wired: pages("Pages wired down")? * page,
        compressed: pages("Pages occupied by compressor")? * page,
    })
}

/// Linhas de `ps -Aceo pid=,rss=,pcpu=,comm= -m`: já vêm ordenadas por memória.
pub fn parse_ps(out: &str, max: usize) -> Vec<Proc> {
    out.lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (pid, rss, cpu) = (parts.next()?.parse().ok()?, parts.next()?, parts.next()?);
            let name = parts.collect::<Vec<_>>().join(" ");
            Some(Proc { pid, name, rss: rss.parse::<u64>().ok()? * 1024, cpu: cpu.to_string() })
        })
        .take(max)
        .collect()
}

pub fn memory() -> Option<Mem> {
    parse_vm_stat(&run("/usr/bin/vm_stat", &[])?)
}

/// ponytail: mostra o RSS, que não bate exatamente com a coluna "Memória" do Monitor de Atividade.
pub fn top_processes(max: usize) -> Vec<Proc> {
    run("/bin/ps", &["-Aceo", "pid=,rss=,pcpu=,comm=", "-m"])
        .map(|out| parse_ps(&out, max))
        .unwrap_or_default()
}

/// Um item que pode ir para a Lixeira: pasta de cache ou arquivo grande.
#[derive(Debug)]
pub struct Item {
    pub path: PathBuf,
    pub size: u64,
}

/// Espaço ocupado em disco (blocos), sem seguir links.
/// ponytail: arquivos com hard link contam mais de uma vez.
fn disk_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else { return 0 };
    if meta.is_dir() {
        fs::read_dir(path).map_or(0, |dir| dir.flatten().map(|e| disk_size(&e.path())).sum())
    } else {
        meta.blocks() * 512
    }
}

fn top(mut items: Vec<Item>, max: usize) -> Vec<Item> {
    items.sort_by(|a, b| b.size.cmp(&a.size));
    items.truncate(max);
    items
}

/// As maiores pastas de `~/Library/Caches` com pelo menos `min` bytes.
pub fn caches(home: &Path, min: u64, max: usize) -> Vec<Item> {
    let items = fs::read_dir(home.join("Library/Caches"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| Item { size: disk_size(&e.path()), path: e.path() })
        .filter(|item| item.size >= min)
        .collect();
    top(items, max)
}

fn collect_big(path: &Path, min: u64, out: &mut Vec<Item>) {
    let Ok(meta) = fs::symlink_metadata(path) else { return };
    if meta.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            collect_big(&entry.path(), min, out);
        }
    } else if meta.is_file() && meta.blocks() * 512 >= min {
        out.push(Item { path: path.to_path_buf(), size: meta.blocks() * 512 });
    }
}

/// Os maiores arquivos da pasta pessoal com pelo menos `min` bytes.
/// Fica fora `~/Library` (dados de apps: apagar ali quebra coisas) e a própria Lixeira.
/// ponytail: lista arquivos de dentro de pacotes (.app, bibliotecas de fotos) um a um.
pub fn big_files(home: &Path, min: u64, max: usize) -> Vec<Item> {
    let mut items = Vec::new();
    for entry in fs::read_dir(home).into_iter().flatten().flatten() {
        let name = entry.file_name();
        if name != "Library" && name != ".Trash" {
            collect_big(&entry.path(), min, &mut items);
        }
    }
    top(items, max)
}

/// A pasta é de dependências ou de build, e o arquivo que a recria está no lugar?
fn rebuildable(dir: &Path) -> bool {
    let beside = |file: &str| dir.parent().is_some_and(|parent| parent.join(file).is_file());
    match dir.file_name().and_then(|name| name.to_str()) {
        Some("node_modules" | ".next") => beside("package.json"),
        Some("target") => beside("Cargo.toml"),
        Some(".venv" | "venv") => dir.join("pyvenv.cfg").is_file(),
        _ => false,
    }
}

fn collect_projects(path: &Path, min: u64, out: &mut Vec<Item>) {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    if rebuildable(path) {
        let size = disk_size(path);
        if size >= min {
            out.push(Item { path: path.to_path_buf(), size });
        }
        return;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if name.starts_with('.') || name.ends_with(".app") {
        return;
    }
    for entry in fs::read_dir(path).into_iter().flatten().flatten() {
        collect_projects(&entry.path(), min, out);
    }
}

/// Pastas que o próprio projeto recria (`npm install`, `cargo build`, `python -m venv`),
/// com pelo menos `min` bytes. Só entra a que tem ao lado o arquivo que a recria.
/// Ficam fora `~/Library`, pastas ocultas (em `~/.nvm` e `~/.cargo` moram instalações
/// globais, não projetos) e o que está dentro de um `.app`.
/// ponytail: só Node, Rust e Python; outros (Gradle, Pods, DerivedData) quando fizerem falta.
pub fn project_dirs(home: &Path, min: u64, max: usize) -> Vec<Item> {
    let mut items = Vec::new();
    for entry in fs::read_dir(home).into_iter().flatten().flatten() {
        if entry.file_name() != "Library" {
            collect_projects(&entry.path(), min, &mut items);
        }
    }
    top(items, max)
}

/// Algo que o launchd abre sozinho para este usuário, no login ou em horário marcado.
pub struct Agent {
    pub label: String,
    pub on: bool,
    /// Caminho do .app, quando é um app de "Abrir ao iniciar sessão" e não um LaunchAgent.
    pub app: Option<String>,
}

/// Os rótulos marcados como desligados na saída de `launchctl print-disabled`.
pub fn parse_disabled(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|line| line.trim().strip_suffix(" => disabled"))
        .map(|label| label.trim_matches('"').to_string())
        .collect()
}

/// O `Label` do arquivo: é por ele, não pelo nome do arquivo, que o launchd atende.
fn plist_label(path: &Path) -> Option<String> {
    let from_xml = |xml: String| {
        let label = xml.split("<key>Label</key>").nth(1)?.split("<string>").nth(1)?.split("</string>").next()?;
        (!label.contains('&')).then(|| label.trim().to_string())
    };
    // Plist binário (ou com escapes no rótulo) fica para o plutil.
    fs::read_to_string(path)
        .ok()
        .and_then(from_xml)
        .or_else(|| Some(run("/usr/bin/plutil", &["-extract", "Label", "raw", "-o", "-", path.to_str()?])?.trim().to_string()))
}

fn list_agents(dirs: &[PathBuf], off: &[String]) -> Vec<Agent> {
    let mut labels: Vec<String> = dirs
        .iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "plist"))
        .filter_map(|path| plist_label(&path))
        // Rótulo com barra ou espaço não é rótulo (ou é mensagem de erro do plutil).
        .filter(|label| !label.is_empty() && !label.contains(|c: char| c == '/' || c.is_whitespace()))
        // Nos da Apple não se mexe; o do próprio Vupt tem interruptor nos Ajustes.
        .filter(|label| !label.starts_with("com.apple.") && label != "com.lacerdamix.vupt")
        .collect();
    labels.sort_by_key(|label| label.to_lowercase());
    labels.dedup(); // o mesmo agente pode estar na pasta pessoal e em /Library
    labels.into_iter().map(|label| Agent { on: !off.contains(&label), label, app: None }).collect()
}

fn launchd_domain(home: &Path) -> Option<String> {
    Some(format!("gui/{}", fs::metadata(home).ok()?.uid()))
}

/// O que abre sozinho para este usuário.
/// ponytail: só LaunchAgents (pasta pessoal e /Library). LaunchDaemons são do sistema e pedem
/// senha de admin; os apps de "Abrir ao iniciar sessão" vêm de `login_apps`.
pub fn agents(home: &Path) -> Vec<Agent> {
    let off = launchd_domain(home)
        .and_then(|domain| run("/bin/launchctl", &["print-disabled", &domain]))
        .map(|out| parse_disabled(&out))
        .unwrap_or_default();
    list_agents(&[home.join("Library/LaunchAgents"), PathBuf::from("/Library/LaunchAgents")], &off)
}

/// Liga ou desliga pelo launchd: nada é apagado, e vale a partir do próximo login.
pub fn set_agent(home: &Path, label: &str, on: bool) -> bool {
    let Some(domain) = launchd_domain(home) else { return false };
    Command::new("/bin/launchctl")
        .args([if on { "enable" } else { "disable" }, &format!("{domain}/{label}")])
        .status()
        .is_ok_and(|status| status.success())
}

/// Fala com o System Events, a única porta para os apps de "Abrir ao iniciar sessão". Na primeira
/// vez o macOS pergunta se o Vupt pode, e espera a resposta: `None` se a pessoa negar.
/// O caminho vai como argumento, nunca dentro do script.
fn login_items(script: &str, path: &str) -> Option<String> {
    let script = format!("on run argv\nset p to item 1 of argv\ntell application \"System Events\"\n{script}\nend tell\nend run");
    let out = Command::new("/usr/bin/osascript").args(["-e", &script, path]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Os que o Vupt tirou do login, um caminho por linha: é o que permite religar depois.
fn login_off_path(home: &Path) -> PathBuf {
    home.join(".config/vupt/login-desligados.txt")
}

fn login_agents(on: &str, off: &str) -> Vec<Agent> {
    let on: Vec<&str> = on.lines().map(|p| p.trim_end_matches('/')).filter(|p| p.starts_with('/')).collect();
    let off = off.lines().filter(|p| p.starts_with('/') && !on.contains(p));
    let agent = |path: &str, on| {
        let name = path.rsplit('/').next().unwrap_or(path);
        Agent { label: name.trim_end_matches(".app").to_string(), on, app: Some(path.to_string()) }
    };
    on.iter().map(|p| agent(p, true)).chain(off.map(|p| agent(p, false))).collect()
}

/// Os apps de "Abrir ao iniciar sessão". Pode demorar (espera a permissão): rode fora da thread principal.
pub fn login_apps(home: &Path) -> Option<Vec<Agent>> {
    let on = login_items(
        "set out to \"\"\nrepeat with i in login items\nset out to out & (path of i) & linefeed\nend repeat\nreturn out",
        "",
    )?;
    Some(login_agents(&on, &fs::read_to_string(login_off_path(home)).unwrap_or_default()))
}

/// Tira o app do login ou põe de volta. O app em si não é tocado.
pub fn set_login_app(home: &Path, path: &str, on: bool) -> bool {
    let file = login_off_path(home);
    let mut off: Vec<String> = fs::read_to_string(&file).unwrap_or_default().lines().map(str::to_string).collect();
    if !on && !off.iter().any(|p| p == path) {
        // Anota antes de tirar: se não der para anotar, não tira.
        off.push(path.to_string());
        if fs::write(&file, off.join("\n") + "\n").is_err() {
            return false;
        }
    }
    let script = if on {
        "make login item at end with properties {path:p, hidden:false}"
    } else {
        "delete (every login item whose path is p or path is (p & \"/\"))"
    };
    let ok = login_items(script, path).is_some();
    if on && ok {
        off.retain(|p| p != path);
        let _ = fs::write(&file, off.join("\n") + "\n");
    }
    ok
}

/// O `caffeinate` do sistema segurando o sono, e quando ele termina.
static AWAKE: Mutex<Option<(Child, Option<Instant>)>> = Mutex::new(None);

/// Mantém o Mac e a tela acordados por `secs` segundos, ou até `let_sleep`.
/// O `-w` faz o caffeinate sair junto se o Vupt fechar ou cair.
pub fn keep_awake(secs: Option<u32>) -> bool {
    let_sleep();
    let mut cmd = Command::new("/usr/bin/caffeinate");
    cmd.args(["-di", "-w", &std::process::id().to_string()]);
    if let Some(secs) = secs {
        cmd.args(["-t", &secs.to_string()]);
    }
    let Ok(child) = cmd.spawn() else { return false };
    let end = secs.map(|secs| Instant::now() + Duration::from_secs(secs.into()));
    AWAKE.lock().unwrap().replace((child, end));
    true
}

pub fn let_sleep() {
    if let Some((mut child, _)) = AWAKE.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// `None`: o Mac dorme normalmente. `Some(None)`: acordado até desligar. `Some(Some(min))`: faltam minutos.
pub fn awake() -> Option<Option<u64>> {
    let mut awake = AWAKE.lock().unwrap();
    let (child, end) = awake.as_mut()?;
    if !matches!(child.try_wait(), Ok(None)) {
        *awake = None;
        return None;
    }
    Some(end.map(|end| end.saturating_duration_since(Instant::now()).as_secs().div_ceil(60)))
}

/// Menos de um décimo do disco livre: o macOS já sofre para paginar e atualizar.
pub fn disk_low(free: u64, total: u64) -> bool {
    free < total / 10
}

/// Última conferência antes de mandar algo para a Lixeira: só o que está dentro da pasta pessoal.
/// A pasta do item não pode passar por link simbólico: se alguém trocou uma pasta por um link
/// depois da análise, o caminho real cairia fora daqui. O último componente pode ser link
/// (a Lixeira leva o link, não o destino).
/// ponytail: não compara o inode com o da análise; o item é sempre o que o nome aponta agora.
pub fn can_trash(path: &Path, home: &Path) -> bool {
    let lexical = path.is_absolute()
        && path.starts_with(home)
        && !path.components().any(|c| c == Component::ParentDir)
        && ![home.to_path_buf(), home.join("Library"), home.join("Library/Caches")].contains(&path.to_path_buf());
    let real_parent = || {
        let parent = path.parent()?;
        let expected = fs::canonicalize(home).ok()?.join(parent.strip_prefix(home).ok()?);
        Some(fs::canonicalize(parent).ok()? == expected)
    };
    lexical && real_parent() == Some(true)
}

/// Apps (filhos diretos das pastas dadas), do maior para o menor.
/// ponytail: não entra em subpastas de /Applications (ex.: Utilitários).
pub fn apps(dirs: &[PathBuf], max: usize) -> Vec<Item> {
    let items = dirs
        .iter()
        .flat_map(|dir| fs::read_dir(dir).into_iter().flatten().flatten())
        .map(|e| e.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "app"))
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()))
        .map(|path| Item { size: disk_size(&path), path })
        .collect();
    top(items, max)
}

pub fn app_dirs(home: &Path) -> [PathBuf; 2] {
    [PathBuf::from("/Applications"), home.join("Applications")]
}

/// O que um app deixa em `~/Library`, só por nome exato (identificador ou nome do app):
/// melhor deixar um resto para trás do que levar dados de outro app.
/// ponytail: não olha Group Containers (compartilhados entre apps) nem subpastas de fabricante.
pub fn leftovers(home: &Path, id: &str, name: &str) -> Vec<Item> {
    // O disco não diferencia maiúsculas: "Com.Apple.x" abriria a pasta de "com.apple.x".
    let safe = |text: &str| {
        !text.is_empty() && !text.starts_with('.') && !text.contains('/') && !text.to_lowercase().starts_with("com.apple")
    };
    let id_chars = id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    let mut names = Vec::new();
    if safe(id) && id.contains('.') && id_chars {
        for folder in ["Application Support", "Caches", "Logs", "HTTPStorages", "WebKit", "Containers", "Application Scripts"] {
            names.push(format!("{folder}/{id}"));
        }
        names.push(format!("Preferences/{id}.plist"));
        names.push(format!("Saved Application State/{id}.savedState"));
        names.push(format!("HTTPStorages/{id}.binarycookies"));
        names.push(format!("Cookies/{id}.binarycookies"));
        names.push(format!("LaunchAgents/{id}.plist"));
    }
    if safe(name) && name != id {
        for folder in ["Application Support", "Caches", "Logs"] {
            names.push(format!("{folder}/{name}"));
        }
    }
    names
        .iter()
        .map(|rel| home.join("Library").join(rel))
        .filter(|path| fs::symlink_metadata(path).is_ok())
        .map(|path| Item { size: disk_size(&path), path })
        .collect()
}

/// Um app pode ir para a Lixeira se for filho direto de /Applications ou de ~/Applications.
pub fn can_trash_app(path: &Path, home: &Path) -> bool {
    let is_app = path.extension().is_some_and(|ext| ext == "app")
        && !path.components().any(|c| c == Component::ParentDir)
        && fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
    let system = Path::new("/Applications");
    let place = match path.parent() {
        Some(parent) if parent == system => fs::canonicalize(system).is_ok_and(|real| real == system),
        Some(parent) => parent == home.join("Applications") && can_trash(path, home),
        None => false,
    };
    is_app && place
}

/// "1,8 GB", "329 MB".
pub fn human(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB).replace('.', ",")
    } else {
        format!("{:.0} MB", b / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_vm_stat() {
        let out = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
            Pages free:                                     4153.\n\
            Pages wired down:                                100.\n\
            Pages purgeable:                                  10.\n\
            Anonymous pages:                                 210.\n\
            Pages occupied by compressor:                     50.\n";
        let mem = parse_vm_stat(out).unwrap();
        assert_eq!(mem, Mem { app: 200 * 16384, wired: 100 * 16384, compressed: 50 * 16384 });
        assert_eq!(mem.used(), 350 * 16384);
        assert_eq!(parse_vm_stat("lixo"), None);
    }

    #[test]
    fn le_ps() {
        let out = "96482 329632   3.8 Claude Helper (Renderer)\n 2214 1024   0.0 zsh\nlinha ruim\n";
        let procs = parse_ps(out, 5);
        assert_eq!(procs.len(), 2);
        assert_eq!(procs[0].name, "Claude Helper (Renderer)");
        assert_eq!(procs[0].pid, 96482);
        assert_eq!(procs[0].rss, 329632 * 1024);
        assert_eq!(procs[1].cpu, "0.0");
        assert_eq!(parse_ps(out, 1).len(), 1);
    }

    #[test]
    fn formata_tamanho() {
        assert_eq!(human(1932735283), "1,8 GB");
        assert_eq!(human(329 * 1024 * 1024), "329 MB");
    }

    #[test]
    fn varre_caches_e_arquivos_grandes() {
        let home = std::env::temp_dir().join(format!("vupt-teste-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("Library/Caches/grande")).unwrap();
        fs::create_dir_all(home.join("Library/Caches/pequeno")).unwrap();
        fs::create_dir_all(home.join("Documentos/sub")).unwrap();
        fs::write(home.join("Library/Caches/grande/a"), vec![1u8; 300_000]).unwrap();
        fs::write(home.join("Library/Caches/pequeno/a"), vec![1u8; 10]).unwrap();
        fs::write(home.join("Documentos/sub/filme"), vec![1u8; 500_000]).unwrap();
        fs::write(home.join("Documentos/nota"), vec![1u8; 10]).unwrap();

        let found = caches(&home, 100_000, 10);
        assert_eq!(found.len(), 1);
        assert!(found[0].path.ends_with("Library/Caches/grande") && found[0].size >= 300_000);

        // O arquivo de 300 KB dentro de Library não entra nos maiores arquivos.
        let found = big_files(&home, 100_000, 10);
        assert_eq!(found.len(), 1);
        assert!(found[0].path.ends_with("Documentos/sub/filme"));
        assert_eq!(big_files(&home, 1, 1).len(), 1);

        assert!(can_trash(&home.join("Library/Caches/grande"), &home));
        assert!(!can_trash(&home, &home));
        assert!(!can_trash(&home.join("Library/Caches"), &home));
        assert!(!can_trash(&home.join("Documentos/../../fora"), &home));
        assert!(!can_trash(Path::new("/etc/hosts"), &home));
        assert!(!can_trash(Path::new("Documentos/nota"), &home));
        // Apps e restos.
        fs::create_dir_all(home.join("Applications/Coisa.app/Contents")).unwrap();
        fs::write(home.join("Applications/Coisa.app/Contents/bin"), vec![1u8; 50_000]).unwrap();
        fs::create_dir_all(home.join("Applications/pasta")).unwrap();
        fs::create_dir_all(home.join("Library/Application Support/Coisa")).unwrap();
        fs::create_dir_all(home.join("Library/Application Support/Coisa Outra")).unwrap();
        fs::create_dir_all(home.join("Library/Preferences")).unwrap();
        fs::write(home.join("Library/Preferences/br.teste.coisa.plist"), b"x").unwrap();
        fs::write(home.join("Library/Preferences/br.teste.coisa2.plist"), b"x").unwrap();
        let found = apps(&app_dirs(&home)[1..], 10);
        assert_eq!(found.len(), 1);
        assert!(found[0].path.ends_with("Coisa.app") && found[0].size >= 50_000);
        let mut rest: Vec<_> = leftovers(&home, "br.teste.coisa", "Coisa").into_iter().map(|i| i.path).collect();
        rest.sort();
        assert_eq!(rest, [
            home.join("Library/Application Support/Coisa"),
            home.join("Library/Preferences/br.teste.coisa.plist"),
        ]);
        assert!(leftovers(&home, "", "").is_empty());
        assert!(leftovers(&home, "../x", "a/b").is_empty());
        fs::create_dir_all(home.join("Library/Caches/com.apple.coisa")).unwrap();
        assert!(leftovers(&home, "Com.Apple.coisa", "com.apple.coisa").is_empty());
        assert!(leftovers(&home, "br.teste.coisá", "").is_empty());
        assert!(can_trash_app(&home.join("Applications/Coisa.app"), &home));
        assert!(!can_trash_app(&home.join("Applications/pasta"), &home));
        assert!(!can_trash_app(&home.join("Documentos/sub/Coisa.app"), &home));
        assert!(!can_trash_app(Path::new("/System/Applications/Mail.app"), &home));

        // Pasta trocada por link para fora da pasta pessoal: recusa.
        let outside = std::env::temp_dir().join(format!("vupt-fora-{}", std::process::id()));
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("alvo"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, home.join("atalho")).unwrap();
        assert!(!can_trash(&home.join("atalho/alvo"), &home));
        assert!(can_trash(&home.join("atalho"), &home));
        fs::remove_dir_all(&outside).unwrap();
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn lista_o_que_abre_sozinho() {
        let base = std::env::temp_dir().join(format!("vupt-agentes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (user, all) = (base.join("user"), base.join("all"));
        let plist = |dir: &Path, file: &str, label: &str| {
            fs::create_dir_all(dir).unwrap();
            let xml = format!("<plist><dict>\n<key>Label</key>\n\t<string>{label}</string>\n<key>RunAtLoad</key><true/></dict></plist>");
            fs::write(dir.join(file), xml).unwrap();
        };
        plist(&user, "Soleira.plist", "br.soleira.agente"); // o rótulo manda, não o nome do arquivo
        plist(&user, "com.google.keystone.agent.plist", "com.google.keystone.agent");
        plist(&all, "com.google.keystone.agent.plist", "com.google.keystone.agent");
        plist(&all, "com.logi.ghub.plist", "com.logi.ghub");
        plist(&all, "com.apple.algo.plist", "com.apple.algo");
        plist(&user, "com.lacerdamix.vupt.plist", "com.lacerdamix.vupt");
        plist(&user, "ruim.plist", "tem espaço");
        fs::write(user.join("leia-me.txt"), "<key>Label</key><string>nao.e.plist</string>").unwrap();

        let off = parse_disabled("\tdisabled services = {\n\t\t\"com.logi.ghub\" => disabled\n\t\t\"br.soleira.agente\" => enabled\n\t}\n");
        assert_eq!(off, ["com.logi.ghub"]);
        let found: Vec<(String, bool)> =
            list_agents(&[user, all, base.join("nao-existe")], &off).into_iter().map(|a| (a.label, a.on)).collect();
        let want = [("br.soleira.agente", true), ("com.google.keystone.agent", true), ("com.logi.ghub", false)];
        assert_eq!(found, want.map(|(label, on)| (label.to_string(), on)));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn acha_pastas_que_o_projeto_recria() {
        let home = std::env::temp_dir().join(format!("vupt-projetos-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let file = |rel: &str, len: usize| {
            let path = home.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![1u8; len]).unwrap();
        };
        file("GitHub/site/package.json", 2);
        file("GitHub/site/node_modules/lib/index.js", 300_000);
        file("GitHub/site/node_modules/lib/node_modules/dentro/a.js", 200_000);
        file("GitHub/app/Cargo.toml", 2);
        file("GitHub/app/target/release/bin", 150_000);
        file("GitHub/py/.venv/pyvenv.cfg", 2);
        file("GitHub/py/.venv/lib/x.py", 120_000);
        // Sem o arquivo que recria, com nome parecido, pequena, oculta, em Library ou em .app: fora.
        file("GitHub/solta/node_modules/a.js", 300_000);
        file("GitHub/dados/target/planilha", 300_000);
        file("GitHub/py2/venv/lib/x.py", 300_000);
        file("GitHub/mini/package.json", 2);
        file("GitHub/mini/node_modules/a.js", 10);
        file(".nvm/lib/package.json", 2);
        file(".nvm/lib/node_modules/npm/a.js", 300_000);
        file("Library/coisa/package.json", 2);
        file("Library/coisa/node_modules/a.js", 300_000);
        file("Applications/X.app/Contents/package.json", 2);
        file("Applications/X.app/Contents/node_modules/a.js", 300_000);

        let found = project_dirs(&home, 100_000, 10);
        let names: Vec<_> = found.iter().map(|i| i.path.strip_prefix(&home).unwrap().to_str().unwrap()).collect();
        // Do maior para o menor; o node_modules de dentro conta no de fora, não à parte.
        assert_eq!(names, ["GitHub/site/node_modules", "GitHub/app/target", "GitHub/py/.venv"]);
        assert!(found[0].size >= 500_000);
        assert!(found.iter().all(|item| can_trash(&item.path, &home)));
        fs::remove_dir_all(&home).unwrap();

        assert!(disk_low(25, 460) && !disk_low(46, 460) && !disk_low(0, 0));
    }

    #[test]
    fn apps_do_login_guardam_os_desligados() {
        let list = login_agents("/Applications/A B.app/\n\nmissing value\n", "/Applications/C.app\n/Applications/A B.app\n");
        let got: Vec<_> = list.iter().map(|a| (a.label.as_str(), a.on)).collect();
        assert_eq!(got, [("A B", true), ("C", false)]);
        assert_eq!(list[0].app.as_deref(), Some("/Applications/A B.app"));
    }

    #[test]
    fn acordado_liga_e_desliga() {
        assert!(awake().is_none());
        assert!(keep_awake(Some(3600)));
        assert_eq!(awake(), Some(Some(60)));
        assert!(keep_awake(None)); // troca, não acumula
        assert_eq!(awake(), Some(None));
        let_sleep();
        assert!(awake().is_none());
    }
}
