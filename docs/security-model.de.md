[English](security-model.md) · [Français](security-model.fr.md) · Deutsch · [Español](security-model.es.md)

# Verschlüsselung im gehosteten Angebot

Ab Version 1.3.1 muss Kerfy Studio die Verschlüsselung des Datenordners und des Tresors für neue
Server ausdrücklich einschalten. Bestehende Server werden
schrittweise umgestellt. Jeder Schutz greift erst nach erfolgreicher Einrichtung. Bei einer eigenen Installation
bleiben deine Einstellungen erhalten.

## Was wird geschützt?

Der verschlüsselte Ordner enthält deine Unterhaltungen, Dateien, Browserprofile und die verwalteten
Datenträger deiner Agenten. Eine Kopie der Festplatte oder ein beim Hoster gespeichertes Abbild allein
reicht nicht aus, um diesen Ordner zu öffnen. Die Sicherungen werden vor der
Übertragung separat verschlüsselt. Eine gestohlene Sicherung bleibt ohne ihren eigenen Schlüssel unlesbar.

Dein Tresor, die Kennwörter deiner Postfächer und die Zugänge zu anderen Diensten sind zusätzlich geschützt.
Ein Teil des Schlüssels bleibt auf deinem Server. Den anderen verwahrt der Schlüsseldienst von Kerfy Studio
bei Scaleway in Amsterdam. Kein Teil reicht allein aus.

## Was geschieht nach einem Neustart?

Dein Server fordert seinen Schlüsselteil automatisch an. Dein Telefon kann ausgeschaltet bleiben.
Der Dienst prüft die Anfrage. Ein erkannter Start im Rettungsmodus sperrt die Freigabe. Solange der
Datenordner geschlossen ist, wartet dein Server. Ist nur der Tresor noch gesperrt, kannst du die übrigen
Funktionen nutzen.

## Wo liegen die Grenzen?

Wer den laufenden Server kontrolliert, kann auf die geöffneten Daten zugreifen. Kerfy Studio verwaltet
beide Dienste und könnte die Schlüsselteile technisch zusammenführen. Wir versuchen, die Originale vor dem
Löschen zu überschreiben. Lesbare Spuren können bleiben, besonders auf SSDs. Frühere Festplattenabbilder
sind nicht rückwirkend geschützt. Ältere Sicherungen können noch
die damaligen Tresorschlüssel enthalten.

Mehr dazu in der [Datenschutzerklärung](legal/privacy.de.md).
