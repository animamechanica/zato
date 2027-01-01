<h1 align="center"><img src="../assets/zato.png" alt="" width="50" height="50" align="absmiddle"> ZATO</h1>

<p align="center"><a href="../../README.md">English</a> · <a href="README.ru.md">Русский</a> · <strong>Deutsch</strong> · <a href="README.es.md">Español</a> · <a href="README.fr.md">Français</a> · <a href="README.ja.md">日本語</a> · <a href="README.pt-BR.md" title="Português (Brasil)">Português</a> · <a href="README.zh-CN.md">简体中文</a></p>

**ZATO ist ein selbst gehostetes KI-Gateway für dich und deine Freunde.** Auf deinem Rechner läuft ein Chatmodell, der Mini-PC eines Freundes liest die Antworten vor. Dein Bot braucht nur eine Adresse für die OpenAI-kompatible API und einen Clientschlüssel. Ihr entscheidet jeweils selbst, welche Modelle ihr freigebt.

![ZATO-Konsole mit fünf verbundenen Knoten und den letzten Anfragen anhand von Beispieldaten](../assets/overview-de.webp)

- **Eine Adresse.** Verschiebe ein Modell auf einen anderen Server oder ändere das Ziel von `chat/default`. Die Einstellungen deiner Apps bleiben gleich.
- **Deine Zugriffsregeln.** Vergib für jede App und jedes Gateway einen eigenen Schlüssel. Lege Modelle, Aktionen, Gültigkeitsdauer und die Anzahl gleichzeitiger Anfragen fest.
- **Laufzeiten im Blick.** Die Konsole zeigt die zusätzliche Latenz des Gateways getrennt von der gesamten Antwortzeit. Sie erfasst Auslastung, Fehler und, sofern verfügbar, den Tokenverbrauch. Inhalte von Anfragen und Antworten bleiben aus der Statistik heraus.

## Installation

[Lade eine fertige Version](https://github.com/animamechanica/zato/releases/latest) für Linux oder macOS herunter. Die Archive und Debian-Pakete enthalten das optionale Netzwerkmodul. [Installationsanleitung](../QUICKSTART.md#downloads)

### Installation über [crates.io](https://crates.io/crates/zato)

Unter Linux oder macOS brauchst du Rust, Cargo, einen C-Compiler und einen laufenden Modellserver. Führe die Befehle ohne Root-Rechte aus.

```sh
cargo install zato
zato init state
zato start state
```

1. Öffne die [Konsole](http://127.0.0.1:9091) und melde dich mit dem Schlüssel aus `state/operator.key` an.
2. Verbinde unter **Knoten** den Server, wähle ein Modell aus, führe die Prüfung durch und übernimm die Einstellungen.
3. Erstelle unter **Zugriffsschlüssel** einen Clientschlüssel für dieses Modell. Trage in deiner App den Schlüssel, den Modellnamen und die Basis-URL `http://127.0.0.1:8080/v1` ein.

Für spätere Starts reicht der letzte Befehl. Schütze das Verzeichnis `state` vor fremdem Zugriff.

[Erster Start](../QUICKSTART.md) · [Update bei laufenden Anfragen](../QUICKSTART.md#upgrades) · [Aus dem Quellcode starten](../TESTING.md#run-from-source)

## Das ZATO eines Freundes anbinden

Öffne für Tailscale oder Headscale **System → Netzwerk**. Bei einer Installation über Cargo kannst du [das passende Netzwerkmodul ergänzen](../AGENT_OPS.md#tailnet). ZATO erhält eine eigene Adresse. Standardmäßig ist dort nur die API erreichbar. Du kannst die Konsole unter derselben HTTPS-Adresse aktivieren.

Beide Ports sind anfangs nur lokal erreichbar. Gib im privaten Netzwerk nur den Datenport frei. Die Konsole bleibt lokal. Wer die Modelle bereitstellt, erstellt für die vereinbarten Modelle einen Schlüssel vom Typ **Für ein anderes ZATO**. Die andere Person fügt einen ZATO-Knoten hinzu und importiert die Modelle aus dessen Katalog.

Anfragen verarbeitet der Betreiber des jeweiligen Modells. Den direkten Zugriff auf die Modellserver regelt ihr separat. [Anleitung zur Föderation](../AGENT_API.md#peer)

## Für KI-Agenten

Beginne mit [llms.txt](../../llms.txt) oder wähle eine Anleitung auf Englisch.

- [Modell verbinden, Schlüssel ausstellen und Route prüfen](../AGENT_SETUP.md)
- [Modell mit einem Clientschlüssel aufrufen](../AGENT_API.md#client)
- [Gateway betreiben, aktualisieren oder zur vorherigen Version zurückkehren](../AGENT_OPS.md)

Hat dein Agent keinen Zugriff auf das Repository, lade [llms-full.txt](https://zato.computer/llms-full.txt) herunter und hänge die Datei an den Chat an.
