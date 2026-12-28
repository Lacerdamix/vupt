# Vupt — utilitário de macOS em Rust (histórico de clipboard + alternador de janelas + faxina)

> Especificação para construir um app único, nativo e de baixo consumo, que substitui o **Clipy** (histórico de área de transferência) e o **AltTab** (alternador de janelas) num só processo em segundo plano.

---

## 1. Objetivo

Um único processo em Rust, sem Electron, sem webview e sem runtime pesado, que fica na barra de menus e faz duas coisas:

1. **Histórico de clipboard**: guarda o que é copiado e permite colar itens antigos por atalho.
2. **Alternador de janelas**: troca entre **janelas** (não só apps), como o AltTab, com `⌥ Tab` ou substituindo o `⌘ Tab`.

### Metas de consumo (critério de sucesso)

| Métrica | Meta |
|---|---|
| RAM em repouso | **< 20 MB** (RSS) |
| CPU em repouso | **~0%** (picos só ao copiar ou abrir o alternador) |
| Tempo para abrir o alternador | **< 50 ms** depois do atalho |
| Tamanho do .app | < 10 MB |
| Permissões | só **Acessibilidade** (sem Gravação de Tela) |

> Por que o AltTab pesa: ele captura **miniaturas** das janelas (screenshots), o que exige Gravação de Tela e consome RAM e CPU. O `vupt` mostra **ícone do app + título da janela** por padrão. Miniaturas ficam como opcional, para depois.

---

## 2. Escopo

### MVP (v0.1)

**Clipboard**
- [ ] Monitorar o `NSPasteboard` e salvar texto copiado (dedupe do último item)
- [ ] Histórico com limite configurável (padrão: 200 itens)
- [ ] Atalho global (padrão `⌘ ⇧ V`) que abre um painel flutuante com a lista
- [ ] Busca incremental ao digitar no painel
- [ ] `Enter` cola o item no app em foco (põe no pasteboard e simula `⌘ V`)
- [ ] Ignorar conteúdo sensível: itens marcados com `org.nspasteboard.ConcealedType` / `TransientType` (gerenciadores de senha como LastPass)
- [ ] Lista de apps excluídos (não gravar nada copiado deles)
- [ ] Persistência em disco (sobrevive a reinício)

**Alternador de janelas**
- [ ] Atalho global (padrão `⌥ Tab`, opcional `⌘ Tab`) que mostra a lista de janelas abertas
- [ ] Segurar o modificador e apertar `Tab` / `⇧ Tab` para navegar; soltar o modificador ativa a janela
- [ ] Ordem por uso recente (MRU)
- [ ] Incluir janelas minimizadas (opção)
- [ ] `Esc` cancela; `Q` fecha o app selecionado; `W` fecha a janela selecionada; `M` minimiza

**Geral**
- [ ] Ícone na barra de menus com: Preferências, Pausar clipboard, Limpar histórico, Sair
- [x] Abrir no login (LaunchAgent por ora; `SMAppService` quando houver o .app)
- [x] Configuração em arquivo TOML (`~/.config/vupt/config.toml`)

### v0.2 — Faxina (o que valia a pena no CCleaner)
- [ ] **Faxina de caches:** mostra quanto ocupam `~/Library/Caches`, logs, Lixeira e caches de dev (Xcode DerivedData, `cargo`, `npm`, Homebrew) e remove o que for marcado
- [ ] **Desinstalador completo:** remove o app junto com os restos em `~/Library` (preferências, caches, Application Support), achados pelo bundle ID
- [x] **Itens de inicialização:** lista e desliga o que abre sozinho no login (só LaunchAgents do usuário e de `/Library`, via `launchctl enable|disable`; os apps de "Abrir ao iniciar sessão" ficam nos Ajustes do Sistema)

Regras da faxina:
- **Nada apaga sozinho.** Sempre mostra a lista com tamanhos antes, e manda para a Lixeira em vez de apagar direto.
- **Nada fica residente.** A faxina roda quando pedida e termina, sem estourar as metas de consumo da seção 1.
- **Só a pasta do usuário.** Nada que exija Acesso Total ao Disco.

### Depois (v0.3+)
- Maiores arquivos: varre uma pasta e lista o que mais ocupa disco
- Quem está pesando: os 5 processos que mais usam RAM e CPU no menu, com botão de encerrar
- [x] Snippets fixos (como as "Snippets" do Clipy): `~/.config/vupt/trechos.md`, colados pela paleta
- [x] Paleta de comandos (⌘⇧K), colar sem formatação (⌘⌥⇧V), arrumar janelas (⌃⌥ + setas), manter o Mac acordado (`caffeinate`)
- [x] Atalhos do clipboard e da paleta por `RegisterEventHotKey`: o event tap fica cego em campo de senha (Secure Event Input)
- [x] Imagens e arquivos no histórico: no arquivo `history` fica só a referência (`\x1e<hash>\x1eImagem L×A` ou `\x1fcaminho\x1f…`); o PNG vai para `history.images/<hash>.png`, com miniatura feita pelo `sips`
- [x] Itens fixados (pin): começam com `\x1d` no arquivo, ficam no topo, fora do limite e do Limpar
- Miniaturas de janela opcionais (`ScreenCaptureKit`, sob demanda)
- Filtro do alternador por Space ou monitor atual
- Temas (claro/escuro automático segue o sistema)

### Fora do escopo
- "Liberar RAM" (placebo no macOS)
- Limpar histórico e cookies de navegador (exige Acesso Total ao Disco)
- Busca de arquivos duplicados
- Sincronização entre dispositivos
- Plugins ou scripting
- Qualquer UI em webview

---

## 3. Stack técnica

| Peça | Escolha | Motivo |
|---|---|---|
| Linguagem | Rust (stable) | baixo consumo, sem GC |
| Bindings do macOS | `objc2`, `objc2-foundation`, `objc2-app-kit`, `objc2-core-graphics` | bindings modernos e seguros para AppKit |
| Acessibilidade | `objc2-application-services` (ou `accessibility-sys`) | `AXUIElement` para listar e focar janelas |
| Atalhos globais | `CGEventTap` (via `objc2-core-graphics` ou `core-graphics`) | necessário para "segurar ⌥ e soltar", e para engolir o `⌘ Tab` do sistema |
| Armazenamento | `rusqlite` (bundled) **ou** arquivo append-only + `serde` | SQLite facilita busca e limite; arquivo é mais leve |
| Config | leitor próprio em `config.rs` | sem `serde` + `toml`: o arquivo só tem `chave = valor` |
| Logs | `tracing` + `tracing-subscriber` (desligado no release) | |
| Empacotamento | `./bundle.sh` + `codesign` | gerar o `.app` |

**Evitar:** `tauri`, `egui`/`eframe` (puxa GPU e renderer próprio, sobe a RAM), `tokio` (não precisa de async aqui).

---

## 4. Arquitetura

Um processo, **uma thread principal** rodando o `NSApplication` run loop. Tudo é dirigido a eventos. Não há loop ocupado.

```
vupt/
├── Cargo.toml
├── src/
│   ├── main.rs            # boot: NSApplication, status item, registra módulos
│   ├── app.rs             # estado global, roteamento de eventos
│   ├── config.rs          # leitura/escrita do TOML, defaults
│   ├── hotkeys.rs         # CGEventTap: detecta atalhos, engole eventos quando preciso
│   ├── clipboard/
│   │   ├── mod.rs
│   │   ├── watcher.rs     # NSTimer que checa changeCount do NSPasteboard
│   │   ├── store.rs       # persistência + dedupe + limite
│   │   └── paste.rs       # escreve no pasteboard + simula ⌘V
│   ├── switcher/
│   │   ├── mod.rs
│   │   ├── windows.rs     # lista janelas (CGWindowList + AXUIElement), MRU
│   │   └── focus.rs       # ativa app + AXRaise na janela escolhida
│   ├── ui/
│   │   ├── panel.rs       # NSPanel não ativável, flutuante, reutilizado
│   │   ├── clip_list.rs   # NSTableView do histórico + campo de busca
│   │   └── switcher_view.rs # grade de ícones + títulos
│   └── permissions.rs     # checa AXIsProcessTrusted, abre Ajustes se faltar
└── resources/
    ├── Info.plist         # LSUIElement = true (sem ícone no Dock)
    └── icon.icns
```

### Decisões importantes

**Clipboard: polling barato.** O macOS **não tem notificação** de mudança no pasteboard. Ler `NSPasteboard.generalPasteboard.changeCount` a cada **300–500 ms** com um `NSTimer` custa quase nada: é só um inteiro. O conteúdo só é lido quando o número muda.

**Alternador: lista sob demanda.** Não manter a lista de janelas viva o tempo todo. Montar quando o atalho dispara:
1. `CGWindowListCopyWindowInfo(.optionOnScreenOnly | .excludeDesktopElements)` → janelas visíveis, com PID e título (o título pode vir vazio sem Gravação de Tela)
2. Para cada app, `AXUIElementCreateApplication(pid)` → `kAXWindowsAttribute` → título real, estado minimizado
3. Cruzar com a ordem MRU, que é mantida observando `NSWorkspaceDidActivateApplicationNotification` e `kAXFocusedWindowChangedNotification`

**Focar janela:** `NSRunningApplication.activateWithOptions` + `AXUIElementPerformAction(window, kAXRaiseAction)` + `AXUIElementSetAttributeValue(window, kAXMainAttribute, true)`.

**UI reutilizada:** criar o `NSPanel` **uma vez** no boot e só mostrar/esconder. Não recriar a cada atalho.

**Ícones de app:** usar o cache de `NSRunningApplication.icon` em tamanho pequeno (32–64 px). Não guardar imagens grandes.

### Limitações conhecidas
- **Janelas em outros Spaces:** as APIs públicas não listam bem janelas de outros Spaces. O AltTab usa APIs privadas (SkyLight/CGS). O MVP fica com APIs públicas e aceita essa limitação. Se for preciso, avaliar `CGSCopySpacesForWindows` depois.
- **Secure Input:** quando um campo de senha está ativo, o event tap não recebe teclas. É o comportamento esperado.
- **Substituir o `⌘ Tab`:** funciona com o event tap engolindo o evento. Precisa de Acessibilidade, e o sistema pode desativar o tap se ele demorar para responder. Tratar `kCGEventTapDisabledByTimeout` reativando o tap.

---

## 5. Configuração (`~/.config/vupt/config.toml`)

```toml
[clipboard]
enabled = true
hotkey = "cmd+shift+v"
max_items = 200
poll_ms = 400
ignore_apps = ["com.lastpass.LastPass", "com.apple.keychainaccess"]
ignore_concealed = true

[switcher]
enabled = true
hotkey = "alt+tab"          # ou "cmd+tab" para substituir o do sistema
include_minimized = true
show_window_titles = true
thumbnails = false          # futuro

[general]
launch_at_login = false     # vira true quando o .app estiver em /Applications
```

---

## 6. Plano de implementação (marcos)

1. **Esqueleto:** `NSApplication` com `LSUIElement`, ícone na barra de menus com "Sair". Medir a RAM base (meta: < 10 MB).
2. **Permissões:** checar `AXIsProcessTrustedWithOptions` e guiar o usuário para Ajustes → Privacidade → Acessibilidade.
3. **Event tap:** registrar `⌥ Tab` e logar keydown/keyup do modificador.
4. **Clipboard watcher + store:** salvar texto, dedupe, limite, persistência.
5. **Painel do clipboard:** `NSPanel` com busca e lista; `Enter` cola.
6. **Lista de janelas + MRU:** montar a lista e imprimir no log.
7. **UI do alternador:** grade horizontal com ícone + título; navegação com Tab; ativar ao soltar o modificador.
8. **Config TOML + abrir no login.**
9. **Empacotar:** `.app`, assinatura ad-hoc (`codesign -s -`) e teste num usuário limpo.
10. **Medição final** com os critérios da seção 1.
11. **Aposentar os antigos (feito em 2026-12-23):** com clipboard (marco 5) e alternador (marco 7) funcionando, tirar Clipy e AltTab dos itens de login e mandar os dois para a Lixeira, junto com os restos em `~/Library`.

---

## 7. Como medir o consumo

```bash
# RAM (RSS, em KB) e CPU do processo
ps -o pid,rss,%cpu,comm -p $(pgrep -x vupt)

# comparar com o que está rodando hoje
ps -axo rss,%cpu,comm | sort -nr | head -20
```

Também dá para olhar pelo Monitor de Atividade, aba **Memória**, coluna **Memória** (não "Memória Real").

---

## 8. Critérios de aceite

- [ ] RAM < 20 MB e CPU ~0% depois de 10 minutos em repouso, com 200 itens no histórico
- [ ] Copiar num app e colar pelo painel funciona em Safari, VS Code, Terminal e Slack
- [ ] Nada copiado do LastPass aparece no histórico
- [ ] `⌥ Tab` lista todas as janelas do Space atual, incluindo mais de uma janela do mesmo app
- [ ] Soltar o `⌥` foca exatamente a janela selecionada
- [ ] O app sobrevive a sleep/wake e a troca de monitor sem perder o event tap
- [ ] Reiniciar o Mac mantém o histórico e o app abre sozinho

---

## 9. Prompt sugerido para começar (Claude Code / Codex)

> Crie um projeto Rust chamado `vupt` seguindo `SPEC.md`. Comece só pelos marcos 1 a 3 (barra de menus, checagem de permissão de Acessibilidade e event tap logando `⌥ Tab`). Use `objc2` e `objc2-app-kit`, sem tokio, sem egui. Ao final, mostre o RSS do processo em repouso.

---

## 8. v0.2: janela principal ("canivete suíço")

Pedido em 2026-12-23, a partir do mockup do manual da marca (`brand/Manual-de-marca-vupt.pdf`, pág. 6): o Vupt ganha uma janela própria, com barra lateral, além do ícone na barra de menus. Abrir o app pelo Finder ou por Apps mostra essa janela.

| Seção | O que mostra | Estado |
|---|---|---|
| Overview | Cartões de entrada para as outras seções, com um número de resumo em cada | feito |
| Windows | Lista de janelas abertas e ajustes do alternador | alternador pronto; tela a fazer |
| Clipboard | Histórico com busca, fixar e apagar itens | feito |
| Storage | Caches, maiores arquivos, desinstalador com restos; sempre lista antes e manda para a Lixeira | feito (caches, maiores arquivos, pastas de projeto recriáveis, desinstalador com restos e aviso de disco quase cheio); itens de login na página Abrem sozinhos |
| Memory | Uso de memória, processos que mais consomem | feito (só leitura; encerrar processo e CPU total a fazer) |
| Settings | Atalhos, abrir no login, apps ignorados (edita o `config.toml`) | feito (atalhos gravados pelo painel; apps ignorados só no arquivo) |

Regras que continuam: nada apaga sozinho, nada sai para a rede, só a pasta do usuário. A janela só consome enquanto está aberta; fechada, o app volta a ser só o ícone na barra.
