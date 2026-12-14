# Passation — PdfCraft CPU (interface cpui)

Écrit le 13 décembre 2026 pour reprendre le travail. Tout ce qui suit a été vérifié dans le dépôt
`C:\Users\Romain\Documents\MiniMax\PDFCraft-CPU` (Windows, PowerShell, Rust edition 2024).

## 1. Ce qu'est le projet

Fork de PdfCraft (amont `https://github.com/r0mish/pdfcraft`, commit de base `deb20c3`) dont
l'interface egui/wgpu est remplacée par une interface écrite avec **cpui 0.3**, rendue sur le CPU.
Le moteur (`crates/engine`) et le rendu (`crates/render`) ne sont pas modifiés : ce sont le point
fixe. Windows uniquement.

- Nouvelle crate : `crates/ui-cpui` (l'interface).
- Nouveau binaire : `apps/pdfcraft-cpu` (`cargo run -p pdfcraft-cpu -- fichier.pdf`).
- `crates/ui-egui` est conservé comme référence de comportement, hors `default-members`, et ne
  porte plus la marque amont (voir §2).
- Rien n'est commité. `Cargo.toml` et `Cargo.lock` sont modifiés, `crates/ui-cpui/` et
  `apps/pdfcraft-cpu/` sont non suivis, `docs/brand/` est supprimé dans l'arbre de travail.

## 2. État actuel

### Vérifié (session du 13 décembre 2026, après les corrections de §3)

- `cargo check -p pdfcraft-ui-cpui` : sans erreur, sans avertissement.
- `cargo test -p pdfcraft-ui-cpui` : **79 tests, 79 passent** ; `cargo test -p xtask` : 79 aussi, dont
  les quatre de `french.rs`.
- `cargo clippy -p pdfcraft-ui-cpui --all-targets -- -D warnings` : propre.
- `cargo fmt --all --check` : propre.
- `CRAFT_I18N_DIR=… cargo xtask french` : « 634 sentence(s), all translated ». La table
  `crates/ui-cpui/src/text/fr.rs` (634 phrases, 244 reprises du catalogue amont) est écrite par cette
  commande ; `--check` n'écrit rien et échoue s'il manque du français ou si la table est périmée.
- `cargo build -p pdfcraft-cpu` et `cargo build --release -p pdfcraft-cpu` : sans erreur. Le binaire
  release est lié en application fenêtrée (`windows_subsystem = "windows"`, seulement hors debug) :
  un double-clic n'ouvre plus de fenêtre CMD. Une erreur au démarrage n'ayant alors plus de console,
  elle s'affiche dans une boîte de dialogue native (`rfd`, déjà dans l'arbre pour l'interface egui).
- `cargo xtask assets`, `cargo xtask layers`, `cargo xtask parity` : verts.
- `cargo xtask wasm` : « wasm32: 33 crates ok » (la cible `wasm32-unknown-unknown` a été
  installée avec `rustup target add`).
- Captures hors fenêtre (`crates/ui-cpui/examples/capture.rs`) : Fields (libellé de type entier),
  Organize pages (bouton Close, refermé par clic), Word count, Space usage et optimize.reduce
  exécutés sur un worker. Images dans `target/captures/`.

### Fait

- Lecteur complet : rendu CPU des pages, défilement, zoom, rotation de la vue, sélection de texte,
  recherche, onglets, panneaux, thème sombre.
- Outils : huit modules branchés sur le registre de commandes du moteur (voir §5).
- `docs/brand/` (nom et logos de la marque amont) supprimé, et ses 8 entrées retirées de
  `ATTRIBUTION.toml` ; `ATTRIBUTION.md` régénéré par `cargo xtask assets --write`.
- La marque amont retirée aussi du code : `crates/ui-egui/src/brand.rs` supprimé, plus de logo ni
  de wordmark dans About ni sur la carte de l'écran d'accueil, `links.rs` réduit au dépôt source,
  `help.discord` / `help.app_page` / `help.website` retirés du registre, bannière du CLI et
  `serverInfo` MCP sans lien de marque.
- `README.md` réécrit pour le fork (§3.4 fait).
- `crates/ui-cpui/src/worker.rs` : un seul point de lancement des travaux de fond, qui se replie
  sur le fil de l'image quand il n'y a pas de fils (wasm).
- Interface entièrement en français (§3.4), ascenseur vertical de la vue des pages (§3.5), mesures
  de CPU (§3.6).
- `xtask/src/layers.rs` : `ui-cpui` (L7), `cpu` (exempt), l'arête `ui-cpui → platform`, et `cpui`
  dans `UI_CRATES`.

## 3. Ce qui reste à faire

### 3.1 Fait dans la session du 13 décembre 2026

- Compilation, tests (76) et `clippy -D warnings` de `pdfcraft-ui-cpui`, plus `cargo fmt --all`.
- `cargo build -p pdfcraft-cpu`.
- `README.md` réécrit (§3.4 d'alors).
- Défauts 1 à 4 d'alors corrigés et vérifiés par capture :
  1. bouton **Close** ajouté au dialogue Organize pages (refermé par clic dans une capture) ;
  2. `optimize.reduce`, `optimize.advanced`, `optimize.audit` et `file.word_count` passent par
     `crates/ui-cpui/src/worker.rs` et le moteur (`optimize_job`, `space_audit_job`,
     `word_count::count` sur une `ExportSource`) ; `Shell::begin` appelle `export::poll` ;
     les dialogues disent « Optimizing… », « Reducing… », « Measuring… », « Counting… » ;
  3. `dialogs::modal_open(shell)` remplace le test sur `shell.dialog` seul : chaque module expose
     `dialog_open(shell)` et les dialogues des outils bloquent la vue des pages ;
  4. le panneau Fields donne au type de champ sa propre colonne (72 px) à gauche de la valeur,
     qui ne peut donc plus être coupé au bord.

### 3.2 Ce qui reste

1. `print.dialog` construit encore le PDF prêt à imprimer sur le fil de l'image : le moteur n'offre
   pas de tâche pour l'impression (`Session::print_pdf` a besoin de la session), et la façade
   egui de référence fait de même. À rouvrir si le moteur gagne un `print_job`.
2. Aucun dialogue n'a encore été exercé dans une vraie fenêtre : tout est vérifié par compilation ou
   par capture hors écran. Ouvrir l'application et parcourir les menus reste le vrai test de
   recette.
3. Le shell n'évalue pas les conditions du registre (`Needs::Marks(kind)`, etc.) pour les commandes
   des modules : un article de menu peut être proposé alors que le moteur refusera l'édition. Les
   modules laissent le moteur refuser et le disent dans la barre d'état.
4. Marque : le code ne porte plus la marque amont, mais `docs/`, `packaging/`, `ROADMAP.md` et les
   chemins internes (`apps/pdfcraft/src/profile_root.rs`, `crates/ui-egui/src/agents.rs`,
   `agent_settings.rs`) la nomment encore ; `docs/images/` contient 14 captures de l'interface egui
   dont l'une montre le logo amont. À traiter si le fork doit être publié. Les crédits d'auteur des
   `ATTRIBUTION.*` sont légitimes et restent.
5. `cargo xtask i18n-report` se saute (« built without craft-i18n ») : les libellés `help.*`
   retirés n'ont donc pas été vérifiés contre les catalogues. Relancer avec `CRAFT_I18N_DIR`.
6. **Bug ouvert** : avec `--command view.last_page` (et sans doute tout défilement poussé au
   maximum), la zone des pages apparaît blanche dans une capture hors écran : la page visible est
   peinte en couleur papier sans raster. Reproduire avec
   `--sample target/captures/x.png --command view.last_page`. Non diagnostiqué : un `eprintln!`
   temporaire dans la branche `None` de `paint_page` ne l'a montré qu'en début d'exécution, jamais à
   la fin. Pas signalé dans la vraie fenêtre ; à confirmer auprès de l'utilisateur avant d'y passer
   du temps.
7. La session Windows verrouillée empêche toute injection d'entrées réelles (§3.6) : les tests de
   recette dans la vraie fenêtre demandent l'utilisateur devant son écran. `PostMessage` ne suffit
   pas : la fenêtre n'a pas le focus, les touches sont ignorées, alors que `PrintWindow` permet
   quand même de lire ce qu'elle affiche.

### 3.3 Commandes encore sans implémentation

Elles répondent « … is not part of this build yet ». Pour la liste exacte, comparer
`pdfcraft_engine::commands::COMMANDS` avec les identifiants traités dans `commands.rs` et dans les
modules. Les principales :

- signatures numériques : `sign.digital`, `sign.certify`, `sign.certify_invisible` ;
- Fill & Sign : `sign.fill.*` ;
- annotations non portées : `comment.polygon`, `comment.polyline`, `comment.cloud`,
  `comment.callout`, `comment.caret`, `comment.stamp`, `comment.eraser`,
  `comment.freehand_highlight` ;
- `ocr.*`, `a11y.*`, `measure.*`, `doc.compare`, `tools.js_console`, `tools.document_js` ;
- `export.all_images` (le type du moteur n'est pas réexporté par `pdfcraft_engine`) ;
- `edit.edit_text`, `create.clipboard`, `form.merge_data`, `actions.*`, `app.preferences`,
  `view.palette`.

### 3.4 Français : une table générée, pas des littéraux

L'anglais reste la clé : le code n'écrit jamais de français.

- `crates/ui-cpui/src/text.rs` : `tr(&'static str) -> &'static str`, `fill(template, &[&dyn Display])`
  (placeholders `{}` positionnels) et `found(&str) -> &str` pour un texte connu seulement à
  l'exécution.
- `cargo xtask french` (`xtask/src/french.rs`) relit les `tr("…")`/`fill("…")` des sources, et les
  libellés des tables `const` (voir plus bas), prend le français dans le catalogue amont
  (`CRAFT_I18N_DIR`, par défaut `target/craft-i18n`, fichiers `locales/fr/{common,pdfcraft}.tsv`),
  puis dans `crates/ui-cpui/fr-extra.tsv` (393 lignes écrites à la main), et écrit
  `crates/ui-cpui/src/text/fr.rs` trié : **817 phrases** (dont les noms des familles d'outils et de
  leurs commandes, lus dans `crates/engine/src/catalog.rs` : `label:`, `title:`, `item("…")` et
  `menu_item("…")`).
- Une phrase absente des deux sources sort en anglais ; `--check` la signale sans écrire.
- La table est écrite comme `rustfmt` l'écrit (une entrée trop longue passe sur trois lignes, seuil lu
  dans `rustfmt.toml`) : régénérer et `cargo fmt --check` ne se contredisent pas, et un test le
  garde. `--check` distingue « table périmée » de « phrase sans français ».
- `crates/ui-cpui/fr-extra.tsv` est déclaré dans `ATTRIBUTION.toml` (notre travail, licence du
  dépôt) ; son `sha256` est à rafraîchir (`sha256sum`) après chaque phrase ajoutée ou modifiée,
  sinon `cargo xtask assets` échoue.
- Les tables `const` de libellés (`marks.rs`, `organize.rs`, `export.rs`, `forms.rs`, `protect.rs`)
  passent par `tr(nom)` au point d'affichage. L'extracteur ne voyait pas ces phrases (le littéral est
  dans la table, pas dans l'appel) : `tables()` les lit désormais, en écartant les clés, les
  identifiants de commande et les extensions, qui s'écrivent pareil dans toutes les langues. C'est
  ce qui a rattrapé les six cases d'en-tête et de pied de page, les portées, les formats d'export et
  les intitulés des menus (« Affichage », « Aide »).
- Les colonnes de libellés ont été élargies (`LABEL` dans `marks.rs`, `NUMBER_LABEL` dans
  `organize.rs`) : le français est plus long que l'anglais et se coupait au milieu d'un mot.
- `files::file_size` traduit ses unités (`o`, `Ko`, `Mo`, `Go`).
- Vérifié en capture hors écran : accueil, barre de menus et d'outils, panneaux Pages/Champs,
  dialogues Organiser les pages, Numéroter les pages, En-tête et pied de page, Repères d'impression,
  Exporter en image, barre d'état.

### 3.5 L'interface alignée sur la capture de référence

`docs/images/pdfcraft-forms.png` (capture de l'interface egui amont) sert de modèle visuel. La
fenêtre a maintenant :

- **deux rangées d'en-tête** (`chrome.rs`) : les onglets des documents avec un bouton « Ouvrir », et
  à droite l'apparence (engrenage) et les raccourcis ; puis un bouton « Menu » qui déplie tous les
  menus du registre, les onglets des catégories d'outils, la boîte « Rechercher un outil » et les
  actions de la vue (disposition, recherche, impression) ;
- **un panneau « Tous les outils »** à gauche : une ligne par famille d'outils, icône teintée de la
  couleur que lui donne le catalogue, libellé à gauche, chevron ; la ligne ouverte montre ses
  commandes, alignées à gauche et en retrait. Les onglets de catégorie et la recherche filtrent la
  liste. Le groupe `ai` est laissé de côté (`HIDDEN_GROUPS`) : il faut un modèle et un fournisseur,
  que cette interface n'a pas ;
- **un rail d'icônes** à droite (`rail.rs`) : une icône par panneau (le panneau affiché est teinté),
  puis la pastille du numéro de page, les chevrons, le pourcentage de zoom avec son menu, et les
  contrôles de vue (zoom, disposition, rotation, ajustement, recherche) ;
- **un bandeau d'information** sous l'en-tête quand le document a des champs de formulaire, avec le
  bouton « Afficher les champs » ;
- **une bande d'outils flottante** (`chrome::tool_strip`) posée sur le bord gauche des pages :
  sélection, main, note, zone de texte, surlignage, encre, flèche, rectangle, biffure ;
- **une palette** (`theme.rs`) : chrome gris clair, surfaces blanches, accent bleu, coins arrondis,
  plus son équivalent sombre, installée avec `Options::themes`.
- Le panneau latéral a un en-tête titre + nombre + croix (`panels.rs`), la liste des champs une ligne
  compacte par champ avec l'icône de son type, les actions dans un menu « … » (`forms.rs`), et la page
  est dessinée sur le gris du thème, plus sur un fond sombre fixe (`canvas.rs`).
- Trois défauts trouvés en chemin : un clic dans le rail comptait comme un clic dans le fond de la
  barre de défilement (`canvas.rs`, la borne en `x` manquait) ; les libellés français plus longs que
  l'anglais étaient coupés (`LABEL`, `NUMBER_LABEL`) ; la rangée d'actions du panneau Pages débordait,
  elle est devenue une rangée d'icônes avec infobulles.

### 3.6 Ascenseur de la vue des pages

La vue des pages n'avait pas de barre de défilement verticale, d'où l'impression de ne pas pouvoir
descendre dans un gros document (la molette et les touches fonctionnaient déjà). `canvas.rs` dessine
maintenant la piste et le curseur quand les pages dépassent la vue (`paint_scrollbar`), et
`scrollbar_input` saisit et glisse le curseur ; le pointeur qui appartient à l'ascenseur ne touche
pas les pages. Les couleurs viennent du thème, et la largeur comme la longueur minimale du curseur
sont des constantes nommées.

### 3.7 Utilisation CPU mesurée

Machine de mesure : 32 fils logiques, profil `release`, document de 1,7 Mo / 164 pages
(`CIS_Apple_iOS_13_and_iPadOS_13_Benchmark_v1.0.0.pdf`), fenêtre de 1280×860.

| Situation | CPU mesuré |
|---|---|
| Fenêtre ouverte, sans interaction (8 s puis 10 s) | **0,00 s**, soit 0 % : rien n'est repeint au repos |
| Ouvrir le document (1,7 Mo) | 0,20–0,27 s de CPU |
| Tourner une page | **34 ms** de CPU par page |
| Un cran de zoom | **34 ms** de CPU |
| Rendu continu de la fenêtre (harnais hors écran) | 675 images en 11,3 s, ≈ 60 images/s, ≈ 5 ms de CPU par image |

Ce sont les mêmes chemins de code (peinture, rastérisation CPU, cache de pages) que la fenêtre ; en
usage normal, l'application ne consomme du CPU que pendant qu'elle dessine, et le coût reste très
en dessous d'un cœur (0,1 % de la machine pour une page tournée).

Scripts de mesure, hors index : `target/cpu.ps1`, `target/cpu3.ps1`, `target/cpu4.ps1` (fenêtre
réelle), `target/perf.ps1`, `target/perf2.ps1` (harnais, CPU par page et par cran de zoom). Ils
lancent l'application ou l'exemple `capture` et lisent `TotalProcessorTime` du processus.

Limite rencontrée : l'injection d'entrées réelles (`SetCursorPos`, `CopyFromScreen`, `SendInput`)
échoue quand la session Windows est verrouillée ; les touches envoyées à la fenêtre par
`PostMessage` n'ont alors aucun effet. Pour une mesure dans la fenêtre réelle, l'utilisateur doit
être devant son écran ; les chiffres ci-dessus ont été obtenus sans lui.

## 4. Architecture : où toucher quoi

| Fichier | Rôle |
|---|---|
| `lib.rs` | déclaration des modules |
| `app.rs` | le `Shell` : documents ouverts, chrome, `prompt`, `after_edit`, consommation des brouillons et des clics |
| `canvas.rs` | la vue des pages : entrée, peinture, brouillons d'outils |
| `chrome.rs` | les deux rangées d'en-tête, le panneau « Tous les outils », le bandeau, la bande d'outils, la barre d'état |
| `rail.rs` | le rail d'icônes de droite : les panneaux et les contrôles de vue |
| `theme.rs` | la palette claire et sombre |
| `panels.rs` | panneau latéral (Pages, Calques, Propriétés ; les autres sont dessinés par les modules) |
| `dialogs.rs` | dialogues du shell et `PromptThen` |
| `commands.rs` | routage des identifiants de commandes |
| `files.rs` | dialogues natifs, lecture et écriture |
| `find.rs`, `render_cache.rs`, `view.rs`, `geometry.rs`, `tab.rs`, `open.rs`, `keys.rs`, `settings.rs` | recherche, cache de rendu, mise en page, onglets, ouverture en arrière-plan, raccourcis, réglages |
| `worker.rs` | le seul point de lancement des travaux de fond (fil, ou repli sur le fil de l'image en wasm) |
| `tools.rs` | fonctions communes aux outils |
| `annotate.rs`, `organize.rs`, `structure.rs`, `forms.rs`, `exchange.rs`, `marks.rs`, `protect.rs`, `export.rs` | les outils |

Contrat de chaque module d'outils. Ne pas le changer sans toucher au câblage dans `app.rs`,
`dialogs.rs`, `commands.rs` et `panels.rs` :

~~~rust
#[derive(Default)]
pub struct State { /* champs du module */ }

pub fn run(shell: &mut Shell, id: &str, ui: &mut Ui<'_>) -> bool
pub fn dialog(shell: &mut Shell, ui: &mut Ui<'_>) {}
pub fn panel(shell: &mut Shell, ui: &mut Ui<'_>, panel: Panel) -> bool
pub fn file_result(shell: &mut Shell, key: &str, paths: &[PathBuf]) -> bool
pub fn clicked(shell: &mut Shell, page: usize, x: f32, y: f32) -> bool
~~~

- `run` : `true` si l'identifiant appartient au module, `false` sans effet sinon. Ordre d'appel
  dans `commands.rs` : annotate, organize, structure, forms, exchange, marks, protect, export.
- `dialog` : appelé à chaque image, dessine les dialogues du module sous ses propres clés.
- `panel` : `true` si le module a dessiné le panneau demandé ; `false` laisse le shell dessiner.
- `file_result` : appelé quand un dialogue natif se ferme, pour les clés `files::INSERT`,
  `REPLACE`, `ATTACHMENT`, `IMPORT_DATA`, `IMPORT_COMMENTS`, `EXPORT`, `COMBINE`,
  `CREATE_FILE`, `CREATE_IMAGES`.
- `clicked` : après un clic (pas un glisser) sur une page ; le premier module qui agit gagne.

Toute modification du document passe par `tools::apply(shell, edit)` (applique au document actif,
appelle `shell.after_edit()`, rapporte les refus du moteur). Ne jamais appeler
`shell.session.apply` directement.

## 5. Ce que couvre chaque module d'outils

| Module | Identifiants et panneaux |
|---|---|
| `annotate` | `comment.note`, `comment.freetext`, `comment.highlight`, `comment.underline`, `comment.strikeout`, `comment.squiggly`, `comment.ink`, `comment.line`, `comment.arrow`, `comment.square`, `comment.circle`, `comment.list`, `comment.hide_all`, `comment.flatten`, `redact.mark`, `redact.apply`, `redact.clear` ; panneau Comments |
| `organize` | `page.organize`, `page.copy`, `page.cut`, `page.paste`, `page.rotate`, `page.rotate_ccw`, `page.rotate_dialog`, `page.delete`, `page.duplicate`, `page.reverse`, `page.insert_blank`, `page.crop`, `page.boxes`, `page.insert`, `page.replace`, `page.extract`, `page.split`, `page.number`, `page.properties`, `page.combine`, `create.file`, `create.images`, `create.multiple`, `create.multiple_separate`, `edit.bates` |
| `structure` | `bookmark.add`, `bookmark.from_structure`, `bookmark.from_text_styles`, `edit.link`, `edit.links_from_urls`, `edit.remove_links`, `edit.attach`, `edit.text`, `edit.image` ; panneaux Bookmarks et Attachments |
| `forms` | `form.clear`, `form.flatten`, `form.detect`, `form.prepare`, `form.import_data`, `form.export_data`, `form.tab_order.*`, `form.calculation_order`, `form.field.properties`, `form.add.*` ; panneau Fields ; clic sur un champ |
| `exchange` | `comment.import`, `comment.export`, `comment.copy`, `comment.paste`, `comment.summarize`, `comment.attach`, `comment.replace` |
| `marks` | `edit.header_footer` et `.update` / `.remove`, `edit.watermark` et `.update` / `.remove`, `edit.background` et `.update` / `.remove`, `prepress.marks`, `prepress.marks.remove`, `prepress.hairlines`, `prepress.convert_colors`, `redact.pages`, `redact.search`, `redact.properties`, `redact.sanitize` |
| `protect` | `protect.password`, `protect.remove`, `protect.unlock`, `protect.properties`, `protect.remove_hidden`, `standards.pdfa`, `sign.validate` ; panneau Signatures |
| `export` | `print.dialog`, `export.image`, `export.text`, `export.docx`, `export.pptx`, `export.html`, `export.rtf`, `optimize.reduce`, `optimize.advanced`, `optimize.audit`, `file.word_count` |

Le shell traite lui-même : `file.*`, `create.blank`, `edit.undo`, `edit.redo`, `edit.find`,
`edit.advanced_search`, `edit.copy`, `view.*`, `comment.list`, `form.fields`, `sign.panel`,
`help.*`.

## 6. Commandes utiles

~~~
cargo check -p pdfcraft-ui-cpui --message-format short
cargo test -p pdfcraft-ui-cpui
cargo clippy -p pdfcraft-ui-cpui --all-targets --message-format short
cargo build -p pdfcraft-cpu
cargo run -p pdfcraft-cpu -- crates/ui-egui/tests/data/form.pdf
~~~

Table française. Sans `CRAFT_I18N_DIR`, la commande cherche `target/craft-i18n` (clone du dépôt de
traductions) ; `--check` vérifie sans écrire et échoue s'il manque une phrase.

~~~
$env:CRAFT_I18N_DIR='C:/Users/Romain/Documents/MiniMax/PDFCraft-CPU/target/craft-i18n'
cargo xtask french
cargo xtask french --check
~~~

Quand une phrase anglaise change ou apparaît : lancer `cargo xtask french --check`, lire les
phrases manquantes, ajouter leur français dans `crates/ui-cpui/fr-extra.tsv`
(`contexte<TAB>anglais<TAB>français`, le contexte étant le nom du fichier), puis régénérer.

Captures hors fenêtre. `PDFCRAFT_CPU_NO_SETTINGS` est obligatoire : sans cette variable, l'exemple
refuse de démarrer, pour ne jamais toucher aux réglages de l'utilisateur.

~~~
$env:PDFCRAFT_CPU_NO_SETTINGS='1'
cargo run -q -p pdfcraft-ui-cpui --example capture -- --sample target/captures/sample.png
cargo run -q -p pdfcraft-ui-cpui --example capture -- crates/ui-egui/tests/data/form.pdf target/captures/form.png
cargo run -q -p pdfcraft-ui-cpui --example capture -- --sample target/captures/annotate.png --tool square --drag 0.2,0.2,0.6,0.35 --panel comments
cargo run -q -p pdfcraft-ui-cpui --example capture -- --sample target/captures/rotate.png --command page.rotate
~~~

Options de l'exemple : `--width`, `--height`, `--scale`, `--page`, `--panel`, `--group` (ouvre une
famille d'outils du panneau, par son identifiant de catalogue, via `Shell::open_tool_group`),
`--find`,
`--dark`, `--turn`, `--zoom`, `--layout`, `--tool`, `--drag x1,y1,x2,y2`,
`--command ID` (répétable), `--click x,y`, `--window-click x,y`, `--type TEXT`, `--enter`.
`--sample` fabrique un document de sept pages avec le moteur.

## 7. Contraintes à respecter

- Ne rien commiter ni pousser sans demande explicite.
- Lints du workspace (voir §3.2) : pas de `unsafe`, pas de `use …::*`, pas de `todo!` ni
  `dbg!`, fonctions courtes, sept paramètres au plus.
- Marque : `docs/brand/` a été supprimé ; ne pas réintroduire le nom ni les logos de la marque
  amont.
- Les crates `craft-*` liées à egui ne doivent pas être utilisées par la nouvelle interface.
- Règle de police : ce qui est exporté, imprimé ou soumis à l'OCR utilise la configuration du
  document, jamais `RenderConfig::on_screen()`. Les rasters d'écran passent par le pool du document.
- Le rendu des pages passe par `ui.custom_area(CANVAS_TAG = 1)` et `App::paint` ; ne pas dessiner
  les pages avec les widgets cpui.
- Ne pas écrire dans `Desktop`, `Downloads`, le dossier personnel ou un dossier temporaire ; les
  captures vont dans `target/captures/`.
- Suppression : `Remove-Item` est refusé par la politique de sécurité ; seule forme acceptée, une
  commande `rm` simple avec des cibles littérales.
- Fichiers du dépôt en LF uniquement (`.gitattributes` : `* -text`).

## 8. Pièges cpui 0.3 déjà rencontrés

N'existent pas : `ui.text_area`, `Element::px()`, `Button::truncate()`, `MenuItem::shortcut`,
une API `open_url`, une transformation affine dans `Frame`. `ui.clipboard_text()` existe (lecture
du presse-papiers). `ui.file_dialog_result(key)` ne renvoie un résultat que dans l'image où le
dialogue se ferme. Les sources sont dans
`C:\Users\Romain\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\cpui-0.3.0`.

## 9. Hors périmètre décidé

Signatures numériques, OCR, comparaison de documents, outils d'accessibilité, mesure, console
JavaScript, tampons, export de toutes les images.

## 10. Comment le travail a été organisé

Le socle (lecteur, chrome, panneaux, câblage) a été écrit par la session principale. Les sept
modules d'outils ont été écrits par des agents, un fichier chacun, en parallèle, puis relus et
corrigés par la session principale. Les tests ont attrapé deux défauts réels, corrigés depuis : un
dépassement d'entier dans `exchange.rs` (saisie de la page 0) et une ligne de permission inventée
dans `protect.rs`, remplacée par les accesseurs du moteur.

Pour continuer, garder la même règle : un fichier par agent, jamais deux agents sur le même
fichier, et `cargo check` en ne corrigeant que les diagnostics de son propre fichier.
