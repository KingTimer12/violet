# Atritos com a API do higanbana-gpui

Pontos em que a API do crate não cobriu o que o Violet precisava, e como ele contornou. A interface
em egui, citada como referência, foi removida: o que falta ao gpui sai daqui.
O crate é só leitura aqui; cada item é candidato a pedido no higanbana-client.

## Splitter

- **Tamanho inicial só por `PanelSize` no `.panel(...)`.** Para restaurar a largura salva, o
  `Shell` relê `Settings` a cada render e passa `PanelSize::Px`/`Fraction`; só vale na
  primeira vez, porque depois o `SplitterState` manda. Um `SplitterState::with_sizes` já
  existe, mas exige montar o estado antes do primeiro render. Funciona, só não é óbvio.

## TreeView

- **Conexão offline precisa de `Children::Nodes(&[])`** para continuar expansível (e assim
  conectar ao expandir); `Children::Leaf` tiraria o chevron. Funciona, mas sem linha "Vazio".
- **`NodeId` é só `u64`.** O app faz hash da chave (`tree.rs`) e trata colisão por sondagem,
  por causa de funções sobrecarregadas (mesmo schema, nome e tipo).
- **Sem filtro de rótulo por callback**: o filtro (`set_filter`) não foi ligado ainda.

## ContextMenu

- **Atalho é só texto** (`.shortcut("cmd-c")` apenas desenha o `Kbd`; não registra nada).

## DataGrid

- **A seleção é em coordenadas da tela.** Depois de ordenar, o `ResultGrid` limpa a seleção,
  porque `(linha, coluna)` passaria a apontar para outros dados.
- **Cópia com cabeçalho** (item "Copy with headers" no menu de contexto) é do app; a tecla
  Cmd/Ctrl+C copia sem cabeçalho, como o egui.
- **Largura inicial** vem de `GridColumn::width`; o Violet manteve o cálculo por amostra de 100
  linhas e `CHAR_WIDTH` fixo em vez do auto-ajuste do crate (que só roda no duplo clique).

## F2

Form, Dialog, PasswordInput, Progress/RunTimer e DocumentTabs.

### Dialog / ConfirmDialog

- **Dialog com estado em `Option`.** Lentes (`|shell| &mut ...`) não podem falhar, então
  os estados dos formulários (`ConnectionDialog`, `VaultDialog`, `TaskUi`) ficam sempre
  presentes e `open` diz se aparecem; o `PasswordPrompt` usa um `get_or_insert_with` só para
  a lente compilar. Uma lente `Fn(&mut V) -> Option<&mut S>` ou um `Dialog::form(state)`
  tiraria esse contorno.

### Form / Field

- **Mensagem de validação do core é texto livre.** `ConnectionProfile::validate` devolve
  `String`; o mapeamento para o campo é por prefixo da mensagem (`Spot`). Um erro tipado
  no core seria melhor (não é do crate, mas pesou aqui).
- `NumberInput` pede `range(1, 65535)`, mas para driver de arquivo a porta é 0; o campo
  fica escondido nesse caso e o valor é forçado a 0 em `finish`.

### PasswordInput

- **`.saved(true)` não tem "esquecer" de verdade no app**: `on_forget` só serve se o app
  apagar a senha do chaveiro; o egui também só troca ao digitar, então não ligamos.
- O texto lido é `&str` do buffer secreto; o `Secret` do core copia para `String` normal
  (inevitável hoje).

### Combobox / SegmentedControl / FileField

- **`Combobox` sem item "(raiz)" fixo.** A pasta da conexão usa um item de valor 0 e o
  índice das pastas somado de 1; o estado guarda `usize`, não um valor tipado.
- **`SegmentedControl` por índice**, não por valor: o app mapeia índice para driver/SSL.

### Progress / RunTimer

- **Progresso determinado de backup/restore** não existe no backend (só linhas de log); o
  painel usa `Progress::indeterminate`. O egui media o tamanho do arquivo de tempos em
  tempos; não portamos.
- `RunTimer` mostra `mm:ss.d` e não tem formato configurável; o painel usa o dele.

### DocumentTabs

- **Estado e dados em dois lugares.** `DocTabsState.order/active` é a verdade da ordem; o
  `Vec<Tab>` do app é reordenado a cada render (`resync_tabs`) pela ordem do estado. Um
  `DocumentTabs` genérico sobre os itens (o app entrega `Vec<T>` e `on_reorder(from, to)`)
  evitaria a sincronização.
- **`on_close` roda antes do estado fechar**, e o app remove a aba (cancelando a consulta)
  ali; ao fechar a última, o app abre outra dentro do próprio `on_close`.
- Sem "não salva": o editor SQL não tem esse conceito; só `loading` (consulta rodando).
- Atalhos (`bind_keys`: Ctrl+Tab, Cmd+W, Cmd+1..9) não foram ligados.

## F4 (primeira parte)

Atalhos, execução por instrução, plano de execução e saúde do servidor.

### TreeTable / FlameGraph

- **Não usados.** Os rótulos ("Operação", "Custo", "Tempo", "Abrir tudo") são fixos em português e a
  UI do Violet é em inglês. Também faltam: mais de uma raiz, linhas de detalhe por nó (condições),
  avisos (`Warning`) e custo/tempo ausentes (`Option`). O plano foi desenhado com `div`s
  (`plan.rs`). Rótulos configuráveis e um `.detail_lines(..)`/`.badge(..)` permitiriam trocar.
- O passo sob o mouse no flame graph aparece abaixo do gráfico: `Tooltip` exige um `TooltipState`
  por barra.

### Atalhos

- **`App::bind` também dispara com um `Dialog` modal aberto**; o app confere `dialog_open()`.

### DataGrid

- **Sem `on_select`**: a linha escolhida na saúde do servidor é lida da seleção a cada render.

## F4 (segunda parte)

Catálogo (colunas e chaves estrangeiras), Ask AI e painel do agente. O `Shell` passou a usar o
`Explorer` do egui como estado do catálogo; a lógica de Ask AI, do protocolo do agente e das
ferramentas MCP é uma só para as duas interfaces (`Workbench`, em `ui/mcp_flow.rs`).

### ChatPanel

- **Não usado.** Os textos ("Copiar", "Inserir no editor", "Enviar", "Parar", "código") são fixos em
  português, e a conversa só tem usuário e assistente: faltam chamadas de ferramenta, plano,
  pensamento e avisos. "Inserir no editor" também aparece em bloco que não é SQL. O painel foi
  desenhado com `div`s, então perde o markdown e a lista virtualizada. Rótulos configuráveis e uma
  mensagem com conteúdo próprio (`.entry(|cx| ..)`) permitiriam trocar.

### Texto

- **`text()` não é selecionável.** No egui a resposta podia ser selecionada com o mouse; aqui há só o
  botão de copiar. Um texto somente leitura exige um `RichTextState` por trecho.

### Atalhos

- **Cmd+Enter no `TextArea` nunca chega** quando a combinação está ligada com `App::bind`. O app
  desvia o comando para o diálogo de Ask AI enquanto ele está aberto.

### Ícones

- Um nome inexistente não falha nem avisa: o ícone some. Um teste confere os nomes usados.

## F4 (terceira parte)

Scripts salvos (`script_flow`) e histórico de versões (`revisions_flow`). Onde o script é gravado, o
que se move junto e o diff são os do egui; `gpui/scripts.rs` e `gpui/revisions.rs` só desenham.

### DiffView

- **Não usado.** "Unificado", "Lado a lado", "Expandir tudo" e "linhas iguais (clique para expandir)"
  são fixos em português; a barra pode ser escondida, a linha recolhida não. O diff foi desenhado com
  `scroll_xy` e `Axis1D`, sem expandir trechos nem marcar palavras. Rótulos configuráveis permitiriam
  trocar.

### DocumentTabs

- "Fechar outras" chama `on_close` uma vez por aba; o app junta os vetos numa pergunta só.

### Falta portar

- A F4 está completa. A sessão foi portada depois (abaixo).

## Sessão

As abas abertas e o texto delas, em `gpui/session.rs`, no mesmo `session.json` do egui: gravadas 2 s
depois de uma mudança e ao fechar a janela.

### View e EventCx

- **`cx.quit()` não passa por `on_close`**: todo caminho que encerra tem de gravar a sessão antes.

## Autocompletar e diagnósticos

Lista, dica do mouse, assinatura e problemas sublinhados, em `gpui/assist.rs`. O que oferecer por
linguagem está em `ui/assist.rs`, usado pelas duas interfaces.

### CodeEditor

- **Sem versão assíncrona da lista**: quando o catálogo chega, o app refaz a lista e chama
  `set_completion` com o cursor de antes.

## Realce por linguagem

Em `gpui/lexers.rs`. O trait `Highlighter` bastou; o `Language` do crate serve de base para o MongoDB.

## Depois da rev cfad5a3

As seções acima que falam em componente "não usado" ou em texto fixo descrevem a rev anterior; a
lib já cobre esses pontos.

Resolvidos pela lib e trocados no Violet: editor (provedor `&mut`, snippet por intervalos, detalhe
do diagnóstico, altura, foco no render, `find_id`, realce), splitter, grid (ordem, cópia,
`on_select`), árvore, menu das abas, diálogos, campos lado a lado, swatch de cor, gravação de
atalhos, plano de execução (`TreeTable`, `FlameGraph`), diff das versões (`DiffView`), painel do
agente (`ChatPanel`), texto selecionável (`SelectableText`), seletores por valor, formato do
`RunTimer` e o timer da sessão (`defer`).

## Depois da rev 57ab04f

Os atritos da rev anterior foram resolvidos pela lib e trocados no Violet: seletores de arquivo do
`FileField` e do "New file…" da conexão assíncronos (`rfd::AsyncFileDialog` + `cx.responder`, com
`pollster` para esperar), aba "Compare" do plano em `TreeTable` com `set_baseline_roots`, texto do
usuário no `ChatPanel` sem markdown (`plain_user`) e placeholder por estado. O `testing::Headless`
já testa o timer da sessão até o arquivo gravado.

## Depois da rev ba227f8

A lib resolveu os dois atritos da comparação de planos: `TreeTable::all_deltas` mostra uma coluna Δ
por medida (usado na aba "Compare") e o passo que só ganhou filhos removidos já abre sozinho (saiu o
`expand_all`).

Atrito que fica: os seletores de salvar e abrir script seguem síncronos, porque fechar uma aba
depende da resposta do diálogo de salvar.

## Design igual ao do egui

Feito: Inter (gravada em `<dados>/fonts` e carregada por `fonts_dir`), tamanhos 11,5/13/13,5, cantos,
tema do sistema (`App::system_theme`) e o plano de execução desenhado no app como no egui (saíram
`TreeTable` e `FlameGraph`).

Precisa da lib:

- **macOS claro abre escuro**: em `hg_system_dark` (`mac_system.m`), sem `NSApp` e sem a chave
  `AppleInterfaceStyle`, `style` é `nil`, e a mensagem a `nil` devolve 0, igual a `NSOrderedSame`.
  Correção: `return style && [style caseInsensitiveCompare:@"Dark"] == NSOrderedSame;`.
- **`TreeView` não deixa desenhar a linha**: faltam cor do ícone por nó, peso do rótulo, detalhe à
  direita em fonte mono, recuo (14 px no egui) e seleção afastada das laterais.

Falta no Violet: na árvore lateral, pastas de conexões, databases e keyspaces, grupos com contagem,
colunas, filtro e botão de nova pasta. Fora dela, barra de título, barra de status e tela inicial.

### Árvore lateral (lib em e806c2b)

- A lib corrigiu o tema claro do macOS e deu à `TreeView` cor de ícone, peso,
  detalhe à direita com fonte própria, recuo e afastamento do fundo.
- Feito: pastas de conexões (criar, renomear, excluir, arrastar), filtro,
  grupos por tipo com contagem, colunas e linhas estimadas das tabelas.
- Feito depois: pastas Schemas/Triggers/Roles/Extensions e lista de bancos do
  servidor, cada um com sua sessão. A escolha de schemas e bancos feita no
  egui é respeitada, e o menu a desfaz.
- Feito depois: chaves do Redis, diálogo para escolher schemas e bancos,
  definição de funções e triggers, renomear e excluir banco.
- Resolvido na lib em 3d95792 e aplicado: clique na linha separado do chevron
  (`on_click`, `toggle_on_click_if`), cor do detalhe e do ponto de status, dica
  da linha. Clicar na tabela abre os dados, ou volta para a aba que já os tem;
  só o chevron abre as colunas.
- Atrito pequeno: `status_color` ignora a transparência da cor (o alfa vira
  1.0). O ponto desconectado sai misturado com o fundo da barra no app.

## Dados, execução e janela

- Feito: abas de tabela com filtro, ordem, páginas e edição; chave
  estrangeira; exportação e cópia; histórico; commit manual; tempo de ida e
  volta; barras de título e status; tela inicial; tema; workspaces e backup;
  providers; atualizações.
- Falha na lib: `code/highlight.rs:414` usa `rest[1..]` e quebra quando o
  caractere tem mais de um byte; devia ser `rest[c.len_utf8()..]`. Contornado
  em `src/gpui/lexers.rs`.
- `GridColumn` só tem nome: falta um segundo texto (o tipo) e um ícone (a
  chave) no cabeçalho.
- `DocTab` não tem cor: a etiqueta da conexão não aparece na aba.
- `Decorations::Custom` no macOS esconde os botões nativos da janela. Falta a
  opção de conteúdo sob a barra com os botões à mostra, como no egui; por ora
  a barra do Violet fica abaixo da nativa.
- `Popover` abre só com clique: o egui mostra o tempo da consulta e a saúde da
  conexão ao passar o mouse.

## Depois da rev a570bcd

Usado no Violet: `preload_gpu` no começo de `gpui::run`. A correção do `Mailbox` (mensagem enviada
antes de a janela abrir) vale para os eventos do backend que chegam durante a partida. O `cx.memo`
não é usado: a view lê estado demais para listar as dependências com segurança.

Uma revisão tela a tela contra o egui fechou o que faltava. A lista de atritos que ela deixou foi
resolvida na rev seguinte.

## Depois da rev ba432c4

Todos os atritos anotados antes foram resolvidos na lib, e os contornos do app saíram:

- `on_menu` diz a célula, a linha ou o cabeçalho do clique direito: saiu `ResultGrid::cell_at`, e o
  cabeçalho ganhou menu (ordenar, copiar o nome).
- `on_copy_advanced` recebe o Ctrl+Shift+C da grade: saiu o atalho da janela.
- `GridColumn::detail` e `icon`: o tipo saiu do nome, e a chave estrangeira tem marca, como no egui.
- `cell_tooltip`: o valor inteiro, também em célula `Custom` e de várias linhas.
- `Select::selected`: saíram as cópias do estado.
- `DocTab::color`: a cor da conexão na aba.
- `Popover::hover`: o tempo da consulta e a latência abrem com o mouse parado.
- `CodeEditor::wrap`: ligado no editor e na prévia do histórico, como no egui.
- Lista de autocompletar: fecha sem foco, reabre ao apagar, e Tab dentro de um snippet vai para a
  próxima parada. Saíram `leave_list` e o `on_key`.
- `highlight.rs` aceita símbolo de mais de um byte: saiu o `Highlighter` que trocava por espaços.
- `cx.capture_frame`: `VIOLET_SNAPSHOT` também na interface gpui (`src/gpui/devtools.rs`).
- `Decorations::CustomWithButtons`: a barra do topo recebe os botões do macOS. **Não testado**: falta
  rodar num Mac.

Anotado, sem precisar mudar nada: no `Headless`, um diálogo com `SegmentedControl` nunca assenta. O
controle pede um quadro até ter a caixa medida, e com o relógio parado a entrada do diálogo não sai
do zero. Os testes ligam `set_reduce_motion(true)` antes (`tests.rs`, `still`).

## Barra de título e fonte no Windows

- **Um diálogo aberto trava a moldura.** O Violet usa `Decorations::CustomWithButtons` também no
  Windows. Com um overlay modal, `Tree::hit_regions` marca a janela toda como `Client`, então não dá
  para arrastar, e `dismiss_outside` trata o clique em minimizar, maximizar ou fechar como clique
  fora: fecha o diálogo e engole o clique. Cabe à lib: deixar valendo, por cima do modal, as regiões
  `window_drag`/`window_control` e os botões dentro delas que chamam `window_command`.
- **Os cantos ficam retos com a barra do app** no Windows 11. O Violet pede
  `DWMWA_WINDOW_CORNER_PREFERENCE` = `DWMWCP_ROUND` (`crates/violet-window`). Cabe à lib, em
  `hg_window_set_decorations`.
- **A barra nativa não segue o tema**: com `Decorations::Native` ela fica clara mesmo com o app
  escuro. O Violet pega o HWND com `App::on_window` e pede `DWMWA_USE_IMMERSIVE_DARK_MODE`
  (`crates/violet-window`). Cabe à lib: ela já sabe qual é o tema e quando ele muda.
- **Família de fonte ausente cai em Segoe UI sem aviso.** O DirectWrite chama a
  `InterVariable.ttf` de "Inter Variable Text" (por causa do eixo óptico), não "Inter Variable".
  Um aviso no stderr quando a reserva entra teria mostrado isso no primeiro dia.

## Diagrama ER

Feito no app, sem componente da lib (`src/gpui/diagram.rs`): tabelas em `div`, ligações e pontos do
fundo em `Shader`, zoom e deslocamento com `scale`/`translate` num elemento de tamanho zero, e `cx.memo`
por tabela. Nada aqui precisa virar padrão da lib; fica anotado o que se achou no caminho.

- **Cada shader e cada recorte é um desenho.** 3.400 ligações custavam ~90 ms por quadro no envio.
  Abaixo de 20% de zoom elas viram `div`s finas, desenhadas antes de todas as tabelas, e os nomes
  depois: três lotes no total, ~7 ms com 3.000 tabelas na tela.
- Resolvido na `5430074`: o clique segue o elemento quando o `mouse_down` muda a ordem dos irmãos (saiu
  a contagem de duplo clique do app), e `on_wheel_event` diz onde está o mouse.
- **Não há como desenhar fora da tela**: o PNG sai de `capture_frame`, então é só o que está à vista. O
  diagrama inteiro sai em SVG, escrito pelo app.

## Visual "espectro"

A luz da barra de título e das boas-vindas é do app (`src/gpui/light.rs`, `motion.rs`). O que faltava
na lib veio na `5430074`, e os contornos saíram:

- O anel de foco pinta só por fora do campo: saíram o fundo opaco e a lupa desenhada pelo app.
- `Toaster` mostra o tom do aviso, e o erro deixou de ser um bloco cheio: saiu a pilha de avisos do app.
- `Button` e `IconButton` trocam de cor com transição.
- `EventCx::set_theme` tem cross-fade: saiu o `set_system_theme` com o mesmo tema duas vezes.
- `Splitter::line_color`: as linhas da moldura usam `sidebar_border`.

Ainda falta: o `Toaster` não tem recuo configurável, então os avisos cobrem a barra de status.

## Depois da rev 3368371

- `DataGrid::detail`: os registros de uma chave estrangeira abrem numa linha extra sob a clicada, como
  era no egui; saiu o painel embaixo da grade (`src/gpui/reference.rs`). O menu dela fica fora da
  grade, porque a linha extra sai da árvore quando não está à vista.
- **A tecla que vem da linha extra só é ignorada pela própria grade.** Um `on_key_down` do app em volta
  do `DataGrid` ainda a recebe, e o Violet marca a origem com `reference_key` para o Delete num botão
  da linha extra não apagar linhas. Ajudaria poder perguntar isso à lib.

## Memória no macOS (pedido)

Parado na tela inicial, o Violet ocupava 124 MB no Mac (footprint, janela de 1360x860 em Retina).
Quase tudo é superfície do tamanho da janela, ~16 MB cada. São dois pontos em `metal_backend.m`:

- **O alvo de quando a janela estava oculta nunca é solto.** Toda janela nasce oculta, então toda
  janela carrega um. Soltar no primeiro quadro à vista: 124 para 107 MB.
- **Três drawables; dois bastam.** 107 para 87 MB. O risco: um quadro que passe do intervalo do vsync
  espera o próximo. Falta olhar a rolagem da grade e o diagrama ER em uso antes de publicar.

```diff
@@ static hg_result metal_attach(hg_context* ctx, hg_window* win)
-        s.layer.maximumDrawableCount = 3;
+        s.layer.maximumDrawableCount = 2;
@@ static hg_result metal_begin_frame(hg_window* win, hg_color clear)
             return HG_OK;
         }
+        /* À vista: solta o alvo de quando estava oculta; volta a ser criado se for coberta. */
+        s.offscreen = nil;
         set_drawable_size(s, win->width, win->height);
```

Do lado do app saiu o ícone grande do Dock, mais ~10 MB: 76 MB com tudo. O que sobra é, em boa parte,
as duas superfícies da janela (~32 MB), que o footprint do macOS conta.

Visto no caminho, sem medir quanto custa: os shaders do Metal são compilados do fonte a cada abertura.
Um `metallib` pronto evitaria isso.
