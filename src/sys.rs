//! Leitura de memória e processos, só enquanto a janela principal está aberta.
//! ponytail: usa `vm_stat` e `ps` do sistema em vez de declarar as chamadas Mach à mão;
//! trocar por host_statistics64/proc_pidinfo se os ~15 ms por leitura incomodarem.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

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
}
