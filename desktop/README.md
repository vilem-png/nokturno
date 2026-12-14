# Nokturno pro Mac a Windows

Stejná appka jako na webu, navíc:

- **Rozhovor s Claudem přes Claude Code a tvoje předplatné.** Claude vidí celou knihovnu, ne jen otevřený dokument. V panelu konzultací přepínáš *Tento dokument* a *Celá knihovna*. Bublinou u nadpisu se zaměříš na jednu sekci.
- **Knihovna na disku.** Každý dokument se zrcadlí jako `.md` do složky `Dokumenty/Nokturno`. Odtud ho Claude čte. Je to zároveň čitelná záloha. Soubory tam neupravuj, appka je přepisuje.
- Návrhy textu od Clauda se do dokumentu nevloží samy. Vložíš je tlačítkem.

## Instalace

Instalátory jsou v [Releases](https://github.com/vilem-png/nokturno/releases): `.dmg` pro Mac, `…-setup.exe` pro Windows.

Appka není podepsaná, takže ji systém napoprvé nechce pustit:

- **Mac:** po přetažení do Aplikací na ni klikni pravým tlačítkem → Otevřít → Otevřít. Kdyby hlásil, že je poškozená, v Terminálu spusť `xattr -cr /Applications/Nokturno.app`.
- **Windows:** v modrém okně SmartScreen klikni na *Další informace* → *Přesto spustit*.

## Claude Code

Appka potřebuje nainstalovaný a přihlášený Claude Code.

- Mac (Terminál): `curl -fsSL https://claude.ai/install.sh | bash`
- Windows (PowerShell): `irm https://claude.ai/install.ps1 | iex`

Pak v terminálu spusť `claude` a přihlas se svým předplatným. Stačí to jednou. Appka ho najde sama, jinak cestu zadáš v Nastavení → AI.

## Nové vydání

Verze je v `desktop/src-tauri/tauri.conf.json`. Po jejím zvýšení stačí pushnout tag, třeba `git tag v1.0.1 && git push origin v1.0.1`. GitHub Actions sestaví obě verze a přidá je do Releases.

Na Macu se dá sestavit i doma: `cd desktop/src-tauri && cargo tauri build`.
