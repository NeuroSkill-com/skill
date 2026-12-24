// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
/** DE "screenshots" namespace translations. */
const screenshots: Record<string, string> = {
  "screenshots.title": "Screenshot-Erfassung",
  "screenshots.enableToggle": "Screenshot-Erfassung aktivieren",
  "screenshots.enableDesc":
    "Aktives Fenster periodisch erfassen und mit einem Vision-Modell für visuelle Ähnlichkeitssuche einbetten.",
  "screenshots.sessionOnlyToggle": "Nur bei Sitzung",
  "screenshots.sessionOnlyDesc": "Nur während aktiver EEG-Aufnahmen erfassen.",
  "screenshots.interval": "Erfassungsintervall",
  "screenshots.intervalDesc":
    "Ausgerichtet an EEG-Embedding-Epochen (je 5 s). 1× = jede Epoche, 2× = jede zweite, bis 12× (60 s).",
  "screenshots.intervalUnit": "s",
  "screenshots.intervalEpoch": "Epoche",
  "screenshots.imageSize": "Bildgröße",
  "screenshots.imageSizeDesc": "Zwischenauflösung (px). Das erfasste Fenster wird auf dieses Quadrat skaliert.",
  "screenshots.imageSizeUnit": "px",
  "screenshots.imageSizeRecommended": "Empfohlen für aktuelles Modell:",
  "screenshots.quality": "WebP-Qualität",
  "screenshots.qualityDesc": "WebP-Kompressionsqualität (0–100). Niedriger = kleinere Dateien.",
  "screenshots.embeddingModel": "Einbettungsmodell",
  "screenshots.embeddingModelDesc": "Vision-Modell für Bild-Einbettungen zur Ähnlichkeitssuche.",
  "screenshots.backendRlx": "RLX (lokal, safetensors)",
  "screenshots.backendMmproj": "mmproj (LLM-Vision-Projektor)",
  "screenshots.backendLlmVlm": "LLM VLM (embed + OCR via vision model)",
  "screenshots.modelNomic": "Nomic Embed Vision v1.5 — 768d",
  "screenshots.reembed": "Screenshots neu einbetten",
  "screenshots.reembedDesc": "Einbettungen für alle Screenshots mit dem aktuellen Modell neu berechnen.",
  "screenshots.reembedBtn": "Neu einbetten & indizieren",
  "screenshots.reembedNowBtn": "Jetzt neu einbetten",
  "screenshots.reembedding": "Einbetten…",
  "screenshots.stale": "veraltet",
  "screenshots.unembedded": "nicht eingebettet",
  "screenshots.estimate": "Geschätzte Zeit:",
  "screenshots.modelChanged": "Einbettungsmodell geändert",
  "screenshots.modelChangedDesc":
    "Screenshots wurden mit einem anderen Modell eingebettet. Für konsistente Suchergebnisse neu einbetten.",
  "screenshots.privacyNote":
    "Alle Screenshots werden nur lokal gespeichert und nie übertragen. Opt-in, standardmäßig sitzungsgebunden.",
  "screenshots.storagePath": "Speicherort: ~/.skill/screenshots/",
  "screenshots.permissionRequired": "Bildschirmaufnahme-Berechtigung erforderlich",
  "screenshots.permissionDesc":
    "macOS benötigt die Berechtigung für Bildschirm- und Systemaudio-Aufnahme, um andere Anwendungsfenster zu erfassen.",
  "screenshots.permissionGranted": "Bildschirmaufnahme-Berechtigung erteilt.",
  "screenshots.openPermissionSettings": "Bildschirmaufnahme-Einstellungen öffnen",
  "screenshots.ocrToggle": "OCR-Texterkennung",
  "screenshots.ocrToggleDesc":
    "Text aus Screenshots extrahieren für textbasierte Suche. Läuft auf dem Vollauflösungsbild vor der Verkleinerung.",
  "screenshots.gpuToggle": "GPU-Beschleunigung",
  "screenshots.gpuToggleDesc":
    "GPU für Bild-Einbettungen und OCR verwenden. Deaktivieren für CPU-Inferenz (gibt GPU für LLM/EEG frei).",
  "screenshots.ocrEngineSelect": "OCR-Engine",
  "screenshots.ocrEngineAppleVision": "Apple Vision — GPU / Neural Engine (empfohlen auf macOS)",
  "screenshots.ocrEngineOcrs": "rlx-ocr — lokale CPU / GPU (plattformübergreifend)",
  "screenshots.ocrAppleVisionHint": "⚡ Apple Vision läuft auf GPU/ANE und ist schneller als rlx-ocr auf macOS",
  "screenshots.ocrActiveModels": "Aktive Modelle",
  "screenshots.ocrInference": "Inferenz",
  "screenshots.ocrTitle": "OCR-Texterkennung",
  "screenshots.ocrEngine": "Lokale OCR",
  "screenshots.ocrDesc":
    "Text wird aus jedem Screenshot in voller Auflösung vor der Verkleinerung mit der rlx-ocr-Engine extrahiert. Der extrahierte Text wird mit nomic-embed-text-v1.5 eingebettet und in einem separaten HNSW-Index für die semantische Textsuche indiziert. OCR-Modelle sind gebündelt und laufen offline — kein Download erforderlich.",
  "screenshots.ocrDetModel": "Erkennungsmodell",
  "screenshots.ocrRecModel": "Texterkennungsmodell",
  "screenshots.ocrTextEmbed": "Texteinbettung",
  "screenshots.ocrIndex": "Textindex",
  "screenshots.ocrSearchHint": "Verwenden Sie das Suchfenster → Tab Bilder, um Screenshot-Text zu suchen.",
  "screenshots.ocrSearchTitle": "Nach Bildschirmtext suchen",
  "screenshots.ocrSearchPlaceholder": "Text in Screenshots suchen…",
  "screenshots.ocrSearchBtn": "Suchen",
  "screenshots.ocrModeSubstring": "Textsuche",
  "screenshots.ocrModeSemantic": "Semantisch",
  "screenshots.ocrNoResults": "Keine passenden Screenshots gefunden.",
  "screenshots.perfTitle": "Pipeline-Leistung",
  "screenshots.perfCapture": "Erfassungs-Thread",
  "screenshots.perfEmbed": "Einbettungs-Thread",
  "screenshots.perfTotal": "gesamt",
  "screenshots.perfWindowCapture": "Fenstererfassung",
  "screenshots.perfOcr": "OCR-Extraktion",
  "screenshots.perfResize": "Größenänderung + Polsterung",
  "screenshots.perfSave": "Speichern + DuckDB",
  "screenshots.perfIterTotal": "Iteration gesamt",
  "screenshots.perfVisionEmbed": "Bild-Einbettung",
  "screenshots.perfTextEmbed": "Text-Einbettung",
  "screenshots.perfQueue": "Warteschlangentiefe",
  "screenshots.perfDrops": "Verworfen",
  "screenshots.perfBackoff": "Drosselung",
  "screenshots.perfDropsHint":
    "Einbettungs-Thread zu langsam — Intervall automatisch erhöht, erholt sich bei leerer Warteschlange",
  "screenshots.perfErrors": "Fehler",
  "screenshots.stats": "Statistiken",
  "screenshots.totalCount": "Screenshots gesamt",
  "screenshots.embeddedCount": "Eingebettet",
  "screenshots.unembeddedCount": "Noch nicht eingebettet",
  "screenshots.staleCount": "Veraltet (anderes Modell)",

  "screenshots.userScreenshotToggle": "Benutzer-Screenshots verfolgen",
  "screenshots.userScreenshotDesc":
    "Erkennt wenn Sie einen Screenshot aufnehmen (Cmd+Shift+3/4 auf macOS, Druck-Taste unter Windows) und importiert ihn für OCR, Suche und EEG-Korrelation. Originaldateien werden nie verschoben oder gelöscht.",
  "screenshots.clipboardImageToggle": "Zwischenablage-Bilder verfolgen",
  "screenshots.clipboardImageDesc":
    "Wenn ein Bild in die Zwischenablage kopiert wird, wird es erfasst und zusammen mit anderen Screenshots für Suche und Analyse indiziert.",
};

export default screenshots;
