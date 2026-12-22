# Atritos com a API do higanbana-gpui

Pontos em que a API do crate não cobriu o que a UI egui faz, e como o Violet contornou.
O crate é só leitura aqui; cada item é candidato a pedido no higanbana-client.

## Splitter

- **Sem callback de fim de arraste.** `on_resize` dispara a cada movimento, então gravar as
  larguras ali escreveria o arquivo de configurações a cada pixel. Contorno: o `Shell` marca
  `layout_dirty` no `on_resize` e grava em `render` quando `SplitterState::dragging()` volta
  a `None`. Um `on_resize_end` (ou `on_drag_end`) tiraria esse polling do render.
- **Tamanho inicial só por `PanelSize` no `.panel(...)`.** Para restaurar a largura salva, o
  `Shell` relê `Settings` a cada render e passa `PanelSize::Px`/`Fraction`; só vale na
  primeira vez, porque depois o `SplitterState` manda. Um `SplitterState::with_sizes` já
  existe, mas exige montar o estado antes do primeiro render. Funciona, só não é óbvio.
- `on_resize` entrega pixels, não frações: a fração dos resultados é recalculada
  (`sizes[1] / soma`).

## TreeView

- **Clique simples só seleciona.** Expandir é pelo chevron, duplo clique ou setas; no egui um
  clique já alterna. Uma opção `.toggle_on_click(true)` aproximaria o comportamento.
- **Sem texto secundário na linha.** O egui mostrava o banco da conexão ao lado do nome
  (`conexão  banco`); o `TreeView` só aceita o rótulo (e o ponto de status). Hoje o nome do
  banco não aparece. Um `.detail(|id| Option<Cow<str>>)` resolveria.
- **Conexão offline precisa de `Children::Nodes(&[])`** para continuar expansível (e assim
  conectar ao expandir); `Children::Leaf` tiraria o chevron. Funciona, mas sem linha "Vazio".
- **`NodeId` é só `u64`.** O app faz hash da chave (`tree.rs`) e trata colisão por sondagem,
  por causa de funções sobrecarregadas (mesmo schema, nome e tipo).
- **Sem filtro de rótulo por callback**: o filtro (`set_filter`) não foi ligado ainda.

## ContextMenu

- **Menu dinâmico por alvo.** O `ContextMenu::target` abre no botão direito, mas os itens são
  fixos por instância. Como o menu da árvore depende do nó clicado, o `Shell` guarda o nó
  (`menu_node`), abre com `MenuState::open_at` pelo `on_context_menu` do `TreeView` e
  monta os itens a cada render. Funciona, mas um `ContextMenu::items_for(|ponto| ...)` ou
  um `MenuItem` com dados evitaria reconstruir a lista.
- **Atalho é só texto** (`.shortcut("cmd-c")` apenas desenha o `Kbd`; não registra nada).

## DataGrid

- **Ordenação é só um evento.** `on_sort` informa `(coluna, direção)` e o app precisa
  reordenar; o grid não aceita um vetor de permutação. O `ResultGrid` guarda `order` e
  traduz linha da tela para linha da origem em `cell`, `cell_text` e na cópia. Uma
  `.row_order(&[usize])` removeria o mapeamento manual.
- **A seleção é em coordenadas da tela.** Depois de ordenar, o `ResultGrid` limpa a seleção,
  porque `(linha, coluna)` passaria a apontar para outros dados.
- **Cópia é só pelo `on_copy`**: o app monta TSV e HTML por conta própria
  (`Selection::to_delimited` e `grid_html`). Servem bem, mas o par é repetido em todo app
  que copia; um `DataGrid::copy_with(|cell| ...)` padrão evitaria.
- **Cópia com cabeçalho** (item "Copy with headers" no menu de contexto) é do app; a tecla
  Cmd/Ctrl+C copia sem cabeçalho, como o egui.
- **Largura inicial** vem de `GridColumn::width`; o Violet manteve o cálculo por amostra de 100
  linhas e `CHAR_WIDTH` fixo em vez do auto-ajuste do crate (que só roda no duplo clique).

## F2

Form, Dialog, PasswordInput, Progress/RunTimer e DocumentTabs.

### Dialog / ConfirmDialog

- **Sem animação de saída.** O diálogo só anima ao abrir; como o app decide `open` por
  `Option`/estado, fechar zera o estado e o conteúdo some no mesmo quadro. Para ter o
  fade de saída, o app precisaria guardar o último conteúdo; não fizemos.
- **Dialog com estado em `Option`.** Lentes (`|shell| &mut ...`) não podem falhar, então
  os estados dos formulários (`ConnectionDialog`, `VaultDialog`, `TaskUi`) ficam sempre
  presentes e `open` diz se aparecem; o `PasswordPrompt` usa um `get_or_insert_with` só para
  a lente compilar. Uma lente `Fn(&mut V) -> Option<&mut S>` ou um `Dialog::form(state)`
  tiraria esse contorno.
- **Rodapé de dois lados.** `.cancel(..).primary(..)` só cobre dois botões; "Testar" à
  esquerda e "Salvar / Salvar e conectar" à direita pedem `.footer(..)` e o `busy` não
  desabilita esses botões (desabilitamos o Testar à mão).

### Form / Field

- **Campos lado a lado** (Host | Porta, Banco | Usuário, como no egui) não existem:
  `Form` empilha. Usar `Field::render` numa linha própria perde o `focus_first_invalid`,
  então ficou empilhado. Um `Form::row(vec![Field..])` resolveria.
- **Mensagem de validação do core é texto livre.** `ConnectionProfile::validate` devolve
  `String`; o mapeamento para o campo é por prefixo da mensagem (`Spot`). Um erro tipado
  no core seria melhor (não é do crate, mas pesou aqui).
- `NumberInput` pede `range(1, 65535)`, mas para driver de arquivo a porta é 0; o campo
  fica escondido nesse caso e o valor é forçado a 0 em `finish`.

### PasswordInput

- **`.saved(true)` não tem "esquecer" de verdade no app**: `on_forget` só serve se o app
  apagar a senha do chaveiro; o egui também só troca ao digitar, então não ligamos.
- **Tremida só por `PasswordState::shake(cx)`**, que exige `EventCx`; o erro do cofre
  chega num clique/Enter, então funciona, mas uma falha vinda de evento assíncrono não
  teria `EventCx` à mão.
- O texto lido é `&str` do buffer secreto; o `Secret` do core copia para `String` normal
  (inevitável hoje).

### Combobox / SegmentedControl / FileField

- **`FileField` só tem "Procurar…" de arquivo.** A pasta do backup e o "Novo arquivo…" do
  SQLite usam `rfd` direto no `on_browse` (síncrono, trava a UI enquanto o seletor está
  aberto). Um `on_browse` assíncrono ou `FileField::folder()` evitaria.
- **`Combobox` sem item "(raiz)" fixo.** A pasta da conexão usa um item de valor 0 e o
  índice das pastas somado de 1; o estado guarda `usize`, não um valor tipado.
- **`SegmentedControl` por índice**, não por valor: o app mapeia índice para driver/SSL.
- **Cor da conexão**: não há seletor de cor/swatch; foram `div`s clicáveis.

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
- **Nova aba abre depois da ativa** (convenção do `DocTabsState::open`), não no fim como
  antes.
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

- **`App::bind` roda antes dos elementos**, então o `ShortcutRecorder` nunca recebe uma combinação já
  ligada. O app solta todos os atalhos ao abrir o diálogo e religa ao fechar. O recorder poderia
  suspender o mapa enquanto grava.
- **`ShortcutRecorder` ignora teclas sem modificador**: F1..F24 não podem ser gravadas (no egui
  podem). O padrão F5/F4 volta pelo botão de restaurar.
- **`App::bind` também dispara com um `Dialog` modal aberto**; o app confere `dialog_open()`.
- **Id do campo de busca do `CodeEditor` é privado.** Abrir a busca por atalho do app exige repetir a
  derivação (`("code-find", id)`) para focar. Falta um `CodeEditor::find_id(id)`.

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

### TreeView

- **Um nó mostra filhos, ou carregando, ou erro.** Uma conexão com falha ainda tem scripts para abrir;
  a falha virou uma linha própria ao lado deles. Faltam linhas de estado junto dos filhos.
- **Sem detalhe à direita do nome** (contagem, banco): o banco de um script de outro banco vai no nome.

### Dialog

- **O foco inicial é sempre o botão de fechar.** Focar um campo ao abrir exige um `spawn_timer`, porque
  o `autofocus` do diálogo roda depois do `cx.focus`. Falta um `.initial_focus(id)`.

### DocumentTabs

- **O menu de contexto da aba não aceita itens do app**: salvar e histórico ficaram no menu "Script" da
  barra.
- "Fechar outras" chama `on_close` uma vez por aba; o app junta os vetos numa pergunta só.

### Falta portar

- A F4 está completa. A sessão foi portada depois (abaixo).

## Sessão

As abas abertas e o texto delas, em `gpui/session.rs`, no mesmo `session.json` do egui: gravadas 2 s
depois de uma mudança e ao fechar a janela.

### View e EventCx

- **`RenderCx` não cria timer.** Quem percebe a mudança é o `render`, porque ela pode vir do editor, das
  abas ou de um comando; ele acorda o app pela `Mailbox`, e só o evento chama `spawn_timer`. Um
  `cx.defer(..)` no `RenderCx` ou um `View::after_event` evitaria a volta.
- **`cx.quit()` não passa por `on_close`**: todo caminho que encerra tem de gravar a sessão antes.

## Autocompletar e diagnósticos

Lista, dica do mouse, assinatura e problemas sublinhados, em `gpui/assist.rs`. O que oferecer por
linguagem está em `ui/assist.rs`, usado pelas duas interfaces.

### CodeEditor

- **O provedor recebe `&V`**: não dá para pedir ao backend o que falta nem guardar o item original. O
  app anota num `RefCell` e o quadro seguinte carrega. Um `&mut V` evitaria isso.
- **Sem versão assíncrona da lista**: quando o catálogo chega, o app refaz a lista e chama
  `set_completion` com o cursor de antes.
- **Snippet só como texto com `${1:x}`**: `$` tem de ser escapado e um valor com `}` não cabe. Aceitar
  as paradas como intervalos seria mais simples.
- **Sem altura própria**: o elemento de `render` precisa de `.flex_1().min_h(0.0)` do app, senão fica
  com 0 px e some, sem aviso. `DataGrid` e `TreeView` já vêm com `size_full`.
- **`on_accept` devolve o `CompletionItem`**, sem chave do app: o item é achado por igualdade.
- **O item escolhido não volta ao primeiro** quando a palavra cresce; o app chama
  `completion_select(0)` no `on_change`.

- **O tooltip de um `Diagnostic` só tem a mensagem**: ele vence o `.hover(..)` do app, então o tipo da dica
  de desempenho vai no começo do texto. Um `detail` como o do `HoverInfo` resolveria.
- **Sem foco pelo `render` nem por quem não tem `EventCx`**: para uma aba nova receber o cursor, o app
  marca o pedido, acorda pela `Mailbox` e foca no evento.

## Realce por linguagem

Em `gpui/lexers.rs`. O trait `Highlighter` bastou; o `Language` do crate serve de base para o MongoDB.

- **`Language` não distingue `obj.palavra` de uma palavra-chave** nem marca `$operador`: o app corrige as
  fichas depois.
