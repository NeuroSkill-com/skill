// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026–2027 NeuroSkill.com
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, version 3 only.
/** FR "tts" namespace translations. */
const tts: Record<string, string> = {
  "ttsTab.backendSection": "Moteur vocal",
  "ttsTab.backendKitten": "KittenTTS",
  "ttsTab.backendKittenTag": "ONNX · Anglais · ~30 Mo",
  "ttsTab.backendKittenDesc": "Modèle ONNX compact, rapide sur tout CPU, anglais uniquement.",
  "ttsTab.backendNeutts": "NeuTTS",
  "ttsTab.backendNeuttsTag": "GGUF · Clonage vocal · Multilingue",
  "ttsTab.backendNeuttsDesc":
    "Backbone LLM GGUF avec décodeur NeuCodec. Clone n'importe quelle voix ; prend en charge l'anglais, l'allemand, le français, l'espagnol.",
  "ttsTab.statusSection": "État du moteur",
  "ttsTab.statusReady": "Prêt",
  "ttsTab.statusLoading": "Chargement...",
  "ttsTab.statusIdle": "Inactif",
  "ttsTab.statusUnloaded": "Non chargé",
  "ttsTab.statusError": "Échec",
  "ttsTab.preloadButton": "Précharger",
  "ttsTab.retryButton": "Réessayer",
  "ttsTab.preloadOnStartup": "Précharger le moteur au démarrage",
  "ttsTab.preloadOnStartupDesc": "Réchauffe le moteur actif en arrière-plan au lancement de l'application",
  "ttsTab.unloadButton": "Décharger",
  "ttsTab.errorTitle": "Erreur de chargement",
  "ttsTab.requirements": "Nécessite espeak-ng dans le PATH",
  "ttsTab.requirementsDesc": "macOS : brew install espeak-ng · Ubuntu : apt install espeak-ng",
  "ttsTab.kittenConfigSection": "Paramètres KittenTTS",
  "ttsTab.kittenVoiceLabel": "Voix",
  "ttsTab.kittenModelInfo": "KittenML/kitten-tts-mini-0.8 · 24 kHz · ~30 Mo",
  "ttsTab.neuttsConfigSection": "Paramètres NeuTTS",
  "ttsTab.neuttsModelLabel": "Modèle de base",
  "ttsTab.neuttsModelDesc":
    "GGUF plus petit = plus rapide ; plus grand = plus naturel. Q4 est recommandé pour la plupart des systèmes.",
  "ttsTab.neuttsVoiceSection": "Voix de référence",
  "ttsTab.neuttsVoiceDesc": "Choisissez une voix prédéfinie ou fournissez votre propre clip WAV pour le clonage vocal.",
  "ttsTab.neuttsPresetLabel": "Voix prédéfinies",
  "ttsTab.neuttsCustomOption": "WAV personnalisé...",
  "ttsTab.neuttsRefWavLabel": "WAV de référence",
  "ttsTab.neuttsRefWavNone": "Aucun fichier sélectionné",
  "ttsTab.neuttsRefWavBrowse": "Parcourir...",
  "ttsTab.neuttsRefTextLabel": "Transcription",
  "ttsTab.neuttsRefTextPlaceholder": "Tapez exactement ce qui est dit dans le clip WAV",
  "ttsTab.neuttsSaveButton": "Enregistrer",
  "ttsTab.neuttsSaved": "Enregistré",
  "ttsTab.voiceJo": "Jo",
  "ttsTab.voiceDave": "Dave",
  "ttsTab.voiceGreta": "Greta",
  "ttsTab.voiceJuliette": "Juliette",
  "ttsTab.voiceMateo": "Mateo",
  "ttsTab.voiceCustom": "Personnalisé...",
  "ttsTab.testSection": "Tester la voix",
  "ttsTab.testDesc": "Tapez n'importe quel texte et appuyez sur Parler pour entendre le moteur actif.",
  "ttsTab.startupSection": "Démarrage",
  "ttsTab.loggingSection": "Journalisation de débogage",
  "ttsTab.loggingLabel": "Journalisation de la synthèse TTS",
  "ttsTab.loggingDesc":
    "Écrit les événements de synthèse (texte, nombre d'échantillons, latence) dans le fichier journal.",
  "ttsTab.apiSection": "API",
  "ttsTab.apiDesc": "Déclenchez la parole depuis n'importe quel script ou outil via l'API WebSocket ou HTTP :",
  "ttsTab.apiExampleWs": 'WebSocket:  {"command":"say","text":"Yeux fermés."}',
  "ttsTab.apiExampleHttp": 'HTTP (curl): POST /say  body: {"text":"Yeux fermés."}',

  "helpTts.overviewTitle": "Synthèse vocale locale (TTS)",
  "helpTts.overviewBody":
    "NeuroSkillTM intègre un moteur de synthèse vocale anglais entièrement local. Il annonce les phases de calibration à voix haute (étiquettes d'action, pauses, fin) et peut être déclenché via l'API WebSocket ou HTTP. Toute la synthèse est locale - aucun internet nécessaire après le téléchargement du modèle de ~30 Mo.",
  "helpTts.howItWorksTitle": "Fonctionnement",
  "helpTts.howItWorksBody":
    "Prétraitement → découpage en phrases (≤400 car.) → phonémisation via libespeak-ng (bibliothèque C, en processus, voix en-us) → tokenisation (IPA → IDs) → inférence ONNX (KittenTTS : input_ids + style + speed → forme d'onde f32) → 1 s de silence → lecture rodio sur la sortie audio par défaut.",
  "helpTts.modelTitle": "Model",
  "helpTts.modelBody":
    "KittenML/kitten-tts-mini-0.8 depuis HuggingFace Hub. Voix : Jasper (en-us). 24 000 Hz mono float32. ONNX quantifié INT8 - CPU uniquement. Mis en cache dans ~/.cache/huggingface/hub/ après le premier téléchargement.",
  "helpTts.requirementsTitle": "Prérequis",
  "helpTts.requirementsBody":
    "espeak-ng doit être installé et dans le PATH - il fournit la phonémisation IPA en processus (bibliothèque C). macOS : brew install espeak-ng. Ubuntu/Debian : apt install libespeak-ng-dev. Alpine : apk add espeak-ng-dev. Fedora : dnf install espeak-ng-devel.",
  "helpTts.calibrationTitle": "Intégration de la calibration",
  "helpTts.calibrationBody":
    "Lorsqu'une session de calibration démarre, le moteur est préchauffé en arrière-plan (téléchargement du modèle si nécessaire). À chaque phase, la fenêtre de calibration appelle tts_speak. La parole ne bloque jamais la calibration - tous les appels TTS sont fire-and-forget.",
  "helpTts.apiTitle": "API - commande say",
  "helpTts.apiBody":
    'Déclenchez la synthèse vocale depuis tout script externe ou agent LLM. La commande retourne immédiatement. WebSocket : {"command":"say","text":"votre message"}. HTTP : POST /say avec body {"text":"votre message"}. CLI : curl -X POST http://localhost:<port>/say -d \'{"text":"bonjour"}\' -H \'Content-Type: application/json\'.',
  "helpTts.loggingTitle": "Journalisation de débogage",
  "helpTts.loggingBody":
    "Activez la journalisation TTS dans Paramètres → Voix pour écrire les événements (texte, échantillons, latence) dans le fichier journal de NeuroSkillTM. Utile pour mesurer la latence et diagnostiquer les problèmes.",
  "helpTts.testTitle": "Testez ici",
  "helpTts.testBody": "Utilisez le widget ci-dessous pour tester le moteur TTS.",
};

export default tts;
