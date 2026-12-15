# Passation — rPdf

Écrit le 15 décembre 2026. Tout ce qui suit a été vérifié sur
`C:\Users\Romain\Documents\MiniMax\PDFCraft-CPU` (Windows 11, Rust stable MSVC, PowerShell 7).
Les commandes sont données en Git Bash.

## 1. Où en est le projet

rPdf est un lecteur/éditeur PDF **Windows**, dont toute l'interface est dessinée sur le CPU avec
`cpui` 0.3 (pas de GPU, pas de webview), en français. C'est une reprise de PdfCraft
(`storytold/pdfcraft`) : le moteur (`crates/engine`), le rendu (`crates/render`) et les crates
sous-jacentes sont inchangés ; `crates/ui-cpui` + `apps/rpdf` sont la nouvelle interface et son
binaire ; `crates/ui-egui` reste l'implémentation egui d'origine, gardée comme référence et hors
du build par défaut.

- Dépôt : https://github.com/r0mish/rpdf (`main`, dernier commit `dcc9ee5`).
- Release publiée : https://github.com/r0mish/rpdf/releases/tag/v0.23.1
  - `rpdf-0.23.1-windows-x64.msi` — 53,7 Mo — SHA-256 `35f7574f1b8a340fe75a34b7acc9af9d9c6d7eb5e04be9ad66ca752787ab91d9`
  - `rpdf-0.23.1-windows-x64-portable.zip` — 66 Mo — SHA-256 `4b3b8b8ed95765f2ae920e8ad57e46c759f6846ba5686e4ccc960aa09134a9fd`
- Tout est dit « rPdf » à l'écran (titre de fenêtre, en-tête, À propos, installeur, éditeur,
  raccourcis, menus contextuels) ; les noms techniques restent en minuscules (`rpdf.exe`,
  `rpdf-*` pour les 41 crates, clés de registre, `%APPDATA%\rpdf`).

## 2. Ce qui est vérifié et fonctionne

- Interface 100 % française : table générée `crates/ui-cpui/src/text/fr.rs` (817 phrases, toutes
  traduites) par `cargo xtask french`, à partir du catalogue craft-i18n + `crates/ui-cpui/fr-extra.tsv`.
- Icône propre à rPdf (tuile rouge + page blanche), embarquée dans `rpdf.exe` (ressource 1), icône
  de document PDF (ressource 2, `rpdf.exe,-2`), `VERSIONINFO` (ProductName `rPdf`), icône de fenêtre.
- MSI : `ProductName`/`Manufacturer` = `rPdf`, installation **par machine par défaut** (l'assistant
  présélectionne « Everyone on this computer »), `.pdf` associé à `rpdf.Document` dans le contexte
  installé, désinstallation propre des fichiers, modèles OCR et licences inclus.
- Binaires liés en **CRT statique** : aucune dépendance `vcruntime140`/`msvcp140`, rien à installer
  sur un serveur RDS.
- Contrôles verts : `packaging/windows/test-msi.ps1` (24 cas de portée + contrat de registre),
  `check-install-policy.ps1`, `cargo xtask assets`, `cargo xtask layers` (41 crates),
  `cargo xtask parity`, `cargo xtask french`, `cargo fmt --check`.
- Cycle installation/désinstallation silencieux testé (portée utilisateur, sans élévation).

## 3. Reconstruire et republier

```sh
# binaires (CRT statique, ressources Windows obligatoires)
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS='-C target-feature=+crt-static'
export RPDF_REQUIRE_WINRES=1 RPDF_BUILD_CHANNEL=stable
cargo build --release --locked -p rpdf -p rpdf-cli --target x86_64-pc-windows-msvc

# MSI + zip portable, avec les contrôles de l'installeur
export PATH="$PATH:/c/Users/Romain/.dotnet/tools"     # WiX 5.0.2 : dotnet tool install --global wix --version 5.0.2
pwsh -NoProfile -ExecutionPolicy Bypass -File packaging/windows/package.ps1 -Arch x64 \
  -SkipBuild -BuiltWithoutCraftFonts

# tout depuis zéro (compile aussi les binaires)
pwsh -NoProfile -ExecutionPolicy Bypass -File packaging/windows/package.ps1 -Arch x64
```

Les sorties vont dans `dist/release/`. Publier sur la release :

```sh
python target/gh_assets.py dist/release/rpdf-0.23.1-windows-x64.msi \
  dist/release/rpdf-0.23.1-windows-x64-portable.zip     # script de session, jeton via Git Credential Manager
```

Repères utiles : `CRAFT_I18N_DIR` (catalogue de traduction, sinon `target/craft-i18n`),
`CRAFT_FONTS_DIR` (facultatif, `../craft-fonts`), `RPDF_CPU_NO_SETTINGS=1` pour photographier
l'interface sans toucher aux réglages. Scripts de contrôle de la session dans `target/`
(`verify-rpdf.ps1`, `check-icon.ps1`, `perf2.ps1`, `make-icon.py`, `refresh-hashes.py`) — jetables.

## 4. Ce qui reste à faire

Par ordre d'importance pour un usage réel, y compris sur RDS.

### 4.1 La désinstallation laisse l'enregistrement derrière elle

Constat vérifié : après `msiexec /x`, les clés `HKCU\Software\Classes\.pdf`,
`…\Classes\rpdf.Document`, `…\Classes\Applications\rpdf.exe`, `HKCU\Software\rpdf` et
`…\App Paths\rpdf.exe` restent en place (les fichiers, eux, partent). Conséquence : après une
désinstallation, `.pdf` pointe encore vers un ProgID dont l'exécutable a disparu (Windows affiche
alors le sélecteur d'application). Ce défaut est antérieur aux changements récents.

À faire : comprendre pourquoi les lignes `Registry` des composants ne sont pas supprimées
(probablement la résolution `HKMU` à la désinstallation), corriger, et ajouter au contrôle un cas
« après suppression, plus aucune clé » dans `packaging/windows/test-msi.ps1` ou un test PowerShell
d'installation réelle.

### 4.2 Signature du code

Le MSI et l'exe ne sont pas signés : SmartScreen avertit à chaque téléchargement, et certains
serveurs RDS bloquent les installeurs non signés par stratégie. `packaging/windows/sign.ps1`
attend `WINDOWS_CERTIFICATE` (ou les variables `AZURE_*`). À faire : acheter/obtenir un certificat
de signature de code, poser les secrets GitHub, vérifier que `release.yml`/`rpdf-release.yml`
signent bien les artefacts Windows.

### 4.3 Identifiants encore hérités de l'amont

Ni l'icône ni l'éditeur ne sont plus ceux de l'amont, mais plusieurs **identifiants techniques**
portent encore l'organisation d'origine : `ai.storyteller.rpdf` (icônes hicolor, `.desktop`,
metainfo, AppImage/Flatpak), `com.rpdf.app` (`app_id` de la fenêtre dans
`crates/ui-cpui/src/app.rs`), et `packaging/nightly-*` qui teste des sujets de certificat
« Learning Machines Inc ». À renommer si tu publies hors Windows (le renommage touche les noms de
fichiers d'icônes et `ATTRIBUTION.toml`, donc à faire d'un bloc).

### 4.4 Version et release

La version `0.23.1` est celle de l'amont, et la release `v0.23.1` contient des fichiers construits
à la main ; le workflow `rpdf-release.yml` publie son propre zip d'exe quand on pousse un tag `v*`.
À faire : `cargo xtask version set 0.1.0`, taguer `v0.1.0`, laisser le workflow publier — les
MSI/zip actuels deviendraient une simple archive de transition. Penser aussi à vérifier
`.github/workflows/release.yml` (pipeline amont multi-OS) : il n'est pas utile à rPdf Windows et
peut être supprimé ou laissé en sommeil.

### 4.5 Vérifications jamais lancées sur cette machine

`cargo xtask ci` complet, `cargo clippy -p rpdf -p rpdf-ui-cpui --all-targets -- -D warnings`,
`cargo test -p rpdf-ui-cpui`, `cargo xtask wasm`, `cargo xtask i18n-report`. Seuls les builds
release, `cargo test -p rpdf-engine --lib links::` et les contrôles d'assets/parité ont tourné ici.
La CI GitHub a échoué sur la porte de qualité à cause du nom de catalogue de traduction renommé en
`rpdf.tsv` (`craft-i18n` fournit toujours `pdfcraft.tsv`) ; c'est corrigé depuis (`dcc9ee5`) et la
compilation `rpdf-ui-egui` avec `CRAFT_I18N_DIR` passe, mais **le run CI de `dcc9ee5` reste à
confirmer vert**.

### 4.6 Test d'installation réelle

Tous les contrôles de l'installeur lisent la base MSI sans installer. Il reste à faire, une fois,
sur une machine propre **élevée** puis sur un vrai hôte RDS : installation par machine, ouverture
d'un PDF par double-clic pour un compte neuf, deux utilisateurs en session simultanée, mise à
jour par-dessus une version précédente, puis désinstallation.

### 4.7 Menus et détails d'intégration

- `%APPDATA%\rpdf\settings.json` par utilisateur : bon pour RDS, à documenter côté déploiement.
- Installation silencieuse : passer `ALLUSERS=1` (`msiexec /i … ALLUSERS=1 /qn`), l'assistant ne
  sert à rien en déploiement.
- Vérifier le rendu de l'icône dans la barre des tâches et dans l'Explorateur après installation
  (l'exe a bien la ressource ; à confirmer sur un poste installé).

### 4.8 Nettoyages divers

- Le dossier local s'appelle encore `PDFCraft-CPU` (ce document y fait référence) ; à renommer en
  `rpdf` quand aucune session n'y travaille.
- L'ancien dépôt `r0mish/pdfcraft-snapshot` existe toujours : le jeton enregistré n'a pas le droit
  `delete_repo`. À supprimer depuis l'interface GitHub.
- `ROADMAP.md`, `docs/gaps.md`, `docs/roadmap.md`, `docs/egui-037-migration-plan.md` décrivent
  encore l'application egui de l'amont : à réécrire ou à déplacer dans `docs/legacy/`.
- Le générateur d'icônes de cette session n'est pas commité (`target/make-icon.py`) alors que
  `packaging/icons.sh` (qui rend les PNG depuis le SVG) demande `resvg`. Commite le générateur ou
  installe `resvg`, sinon icônes et SVG peuvent diverger.
- Le catalogue `docs/` de l'amont cite encore 102 fonctionnalités « shipped » sans outil
  d'automatisation (`cargo xtask parity`), et le README liste ce qui n'est pas implémenté
  (signatures numériques, OCR, accessibilité, mesure, comparaison, console JS, édition de texte
  existant). C'est le vrai backlog produit, indépendant de l'empaquetage.

## 5. À ne pas casser

- Les mentions de l'amont exigées par les licences : `LICENSE-MIT`, `LICENSE-APACHE`,
  `ATTRIBUTION.toml`/`.md`, `NOTICE`, `AGENTS.md`, les URL `storytold/*`, et la phrase du README qui
  dit que le code descend de PdfCraft. **Ne pas** les renommer.
- `UpgradeCode` du MSI (`EA00C367-…`) : le changer casse les mises à jour par-dessus une version
  existante.
- `ATTRIBUTION.toml` : toute modification d'asset exige de rafraîchir son `sha256` puis
  `cargo xtask assets --write` (le contrôle refuse un hash périmé).
- `Cargo.lock` doit rester à jour (`--locked` dans les workflows et les scripts d'empaquetage).
