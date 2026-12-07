# Descripción general

## Transmisión en vivo
{app} transmite métricas de EEG derivadas y el estado del dispositivo a través de un servidor WebSocket local. Los eventos de transmisión incluyen: bandas eeg (~4 Hz: más de 60 puntuaciones), estado del dispositivo (~1 Hz: batería, estado de conexión) y etiqueta creada. Las muestras sin procesar de EEG/PPG/IMU no están disponibles a través de la API WebSocket. El servicio se anuncia a través de Bonjour/mDNS como _skill._tcp para que los clientes puedan descubrirlo automáticamente.

## Comandos
Los clientes pueden enviar comandos JSON a través de WebSocket: estado (instantánea completa del sistema), calibrar (calibración abierta), etiqueta (enviar una anotación), buscar (consulta del vecino más cercano), sesiones (listar grabaciones), comparar (métricas A/B + suspensión + UMAP), suspensión (puesta en escena del sueño), umap/umap_poll (proyección de incrustación 3D). Las respuestas llegan a la misma conexión que JSON con un valor booleano "ok".

# Referencia de comando

## estado
_(ninguno)_

Devuelve el estado del dispositivo, la información de la sesión, los recuentos de embeddings (hoy y en total), el número de etiquetas, la marca de tiempo de la última calibración y la calidad de la señal por canal.

## calibrar
_(ninguno)_

Abre la ventana de calibración. Requiere un dispositivo de transmisión conectado.

## etiqueta
texto (cadena, requerido); label_start_utc (u64, opcional; el valor predeterminado es ahora)

Inserta una etiqueta con marca de tiempo en la base de datos de etiquetas. Devuelve el nuevo label_id.

## buscar
start_utc, end_utc (u64, obligatorio); k, ef (u64, opcional)

Busca en el índice de embeddings HNSW los k vecinos más cercanos dentro del rango de tiempo indicado.

## comparar
a_start_utc, a_end_utc, b_start_utc, b_end_utc (u64, obligatorio)

Compara dos rangos de tiempo devolviendo para cada uno métricas agregadas de potencia de banda (potencias relativas, puntuaciones de relajación/implicación y FAA). Devuelve { a: SessionMetrics, b: SessionMetrics }.

## sesiones
_(ninguno)_

Lista todas las sesiones de embeddings encontradas en las bases de datos diarias eeg.duckdb. Las sesiones son tramos de grabación continuos (un hueco de más de 2 min = nueva sesión). Devuelve primero las más recientes.

## dormir
start_utc, end_utc (u64, obligatorio)

Clasifica cada época de embeddings del rango de tiempo en una fase del sueño (Vigilia/N1/N2/N3/REM) a partir de cocientes de potencia de banda y devuelve un hipnograma con un resumen por fase.

## mapa
a_start_utc, a_end_utc, b_start_utc, b_end_utc (u64, obligatorio)

Pone en cola una proyección UMAP 3D de los embeddings de dos sesiones. Devuelve un job_id para consultar. No bloquea.

## umap_poll
job_id (cadena, requerida)

Consulta el resultado de un trabajo UMAP encolado antes. Devuelve { status: 'pending' | 'done', points?: [...] }.

## decir
texto: cadena (obligatorio)

Pronuncia texto con el TTS del dispositivo. Dispara y olvida: vuelve de inmediato mientras el audio suena en segundo plano. Inicia el motor de TTS en la primera llamada.
