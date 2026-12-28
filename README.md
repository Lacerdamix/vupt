<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="brand/logos/lockup-dark.svg">
    <img src="brand/logos/lockup-light.svg" alt="vupt." width="310">
  </picture>
</p>

<p align="center">Um canivete suíço para o macOS: clipboard, janelas, armazenamento e memória num painel só.</p>

---

O Vupt fica na barra de menus e abre um painel no estilo da Central de Controle: guarda o que você copia, troca de janela no <kbd>⌥</kbd> <kbd>Tab</kbd>, mostra o que ocupa o disco e a memória e desinstala apps com os restos. É escrito em Rust sobre o AppKit, sem Electron e sem runtime.

## O que faz

| | Atalho | |
|---|---|---|
| **Clipboard** | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>V</kbd> | Abre o histórico com busca: texto, imagens e arquivos copiados. <kbd>↩</kbd> ou um clique cola, <kbd>⌘</kbd> <kbd>1</kbd>–<kbd>9</kbd> cola direto, <kbd>⌘</kbd> <kbd>P</kbd> fixa o item (fixado fica no topo e não sai no Limpar), <kbd>⌘</kbd> <kbd>⌫</kbd> apaga. |
| **Janelas** | <kbd>⌥</kbd> <kbd>Tab</kbd> | Alterna entre janelas (não só entre apps), na ordem de uso. <kbd>⌥</kbd> <kbd>⇧</kbd> <kbd>Tab</kbd> volta. |
| **Colar sem formatação** | <kbd>⌘</kbd> <kbd>⌥</kbd> <kbd>⇧</kbd> <kbd>V</kbd> | Cola só o texto do que está copiado, sem fonte, cor nem link. |
| **Paleta** | <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>K</kbd> | Busca apps, ações do Vupt e os seus trechos prontos (`~/.config/vupt/trechos.md`). <kbd>↩</kbd> abre ou cola. |
| **Arrumar janelas** | <kbd>⌃</kbd> <kbd>⌥</kbd> + setas | Metade esquerda ou direita, tela cheia e outro monitor. |
| **Manter acordado** | | Um botão no painel impede o Mac de dormir enquanto estiver ligado. |
| **Armazenamento** | | Caches, maiores arquivos, pastas de projeto que se recriam (`node_modules`, `target`, `.venv`…) e desinstalador (o app e os restos em `~/Library`). Lista com tamanhos antes; só vai para a Lixeira o que você marcar. Avisa no ícone quando o disco está quase cheio. |
| **Memória** | | Uso da RAM e os maiores processos, com um Encerrar que pede ao app para fechar. |
| **Abrem sozinhos** | | Lista o que abre sozinho no login (LaunchAgents) e liga ou desliga cada um. "Incluir apps" traz também os de "Abrir ao iniciar sessão"; o macOS pede a sua permissão na primeira vez. Nada é apagado; vale no próximo login. |
| **Ajustes** | | Abrir no login, trocar os atalhos, pausar o clipboard, permissão de Acessibilidade. |

Clicar no ícone da barra de menus abre o painel; o clique direito abre o menu. O Vupt aparece no Dock, inclusive depois de reiniciar o Mac; <kbd>⌘</kbd> <kbd>Q</kbd> tira do Dock e ele continua na barra de menus (<kbd>⌥</kbd> <kbd>⌘</kbd> <kbd>Q</kbd> encerra de verdade).

Com o alternador aberto: <kbd>←</kbd> <kbd>→</kbd> movem, <kbd>Esc</kbd> cancela, <kbd>M</kbd> minimiza, <kbd>W</kbd> fecha a janela e <kbd>Q</kbd> encerra o app.

## Instalar

Precisa do [Rust](https://rustup.rs) e, para o ícone completo, do Xcode.

```bash
./bundle.sh --install
```

Isso compila, monta e assina o `Vupt.app` e o copia para `/Applications`. Na primeira vez, libere o Vupt em **Ajustes do Sistema › Privacidade e Segurança › Acessibilidade**: sem isso os atalhos não funcionam.

## Configurar

O arquivo `~/.config/vupt/config.toml` é criado na primeira execução. Dá para trocar os atalhos, o tamanho do histórico, os apps ignorados e ligar o `launch_at_login`. Os atalhos também se trocam em Ajustes, no painel, e valem na hora; para o resto, reabra o app depois de editar.

Se o arquivo tiver um erro, o Vupt desliga o clipboard e avisa no menu, em vez de adivinhar o que você quis dizer.

## Privacidade

- O histórico fica só no seu Mac, em `~/Library/Application Support/vupt/`, legível apenas pelo seu usuário. Imagem copiada é guardada ali como PNG (até 16 MB cada, 20 soltas; as fixadas não contam); de arquivo copiado fica só o caminho.
- Senhas não entram: o Vupt ignora o que os gerenciadores de senha marcam como secreto e tudo o que vem dos apps em `ignore_apps`.
- Nada é apagado sozinho: a limpeza lista antes e manda para a Lixeira, só dentro da sua pasta de usuário.
- Nada sai para a rede.

## Marca

O kit completo está em [`brand/`](brand/), com o [manual](brand/Manual-de-marca-vupt.pdf), logos, ícones e tokens.

| Cor | Hex |
|---|---|
| Volt | `#C8FA75` |
| Carbon | `#111113` |
| Graphite | `#242428` |
| Cloud | `#F5F5F3` |
| Muted | `#A1A1AA` |

## Próximos passos

Baixar o uso de memória com o painel fechado. O plano original está em [SPEC.md](SPEC.md).
