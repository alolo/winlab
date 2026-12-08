# TaSQ --- известные проблемы и ограничения / Known Issues

**Язык / Language:** Русский ниже · English follows

## Русская версия

Этот список отражает известные на момент подготовки Preview 0.9.1
ограничения. Он может меняться по мере тестирования и разработки.

### 1. Dante Virtual Soundcard: callback overload --- results after Sparse integration

**Status: Sparse ASIO performance has passed the recorded DVS software
endpoint scenarios; physical Dante receiver validation remains separate
and is not claimed complete.**

Legacy Rodio previously showed playback slowdown and callback overload
with five or more simultaneous Cues. Historical DVS ASIO measurements
(128 channels, 48 kHz, I24, 128-frame buffer, approximately 2.67 ms)
recorded 856/1,665 over-budget callbacks at five instances and
1,255/1,359 at six; maximum callback processing time was 4,757 µs. These
figures are the pre-Sparse Legacy baseline.

After Stage 4.3b2, the user tested Legacy and Sparse through DVS ASIO
with 1 / 4 / 5 / 6 / 7 simultaneously sounding Cues. No slowdown was
observed with Sparse, and synchronization was preserved. The supplied
logs recorded up to 24 `sparse_active_cues`; in one measured window
callback average was 841.45 µs, maximum was 2573 µs, and over-budget
callbacks were 0. This is evidence from one DVS session, not proof of
long-duration stability at 24 Cues or a guarantee across all ASIO/Dante
drivers.

One Performance Monitor file in the archive was empty, so full CPU /
heartbeat statistics for the Sparse session could not be confirmed from
it. The backend also exposes no reliable hardware underrun counter.

**Remaining hardware verification:** on the physical Dante system,
verify Legacy with 1 / 4 Cues only (4 is the known boundary), and Sparse
with 1 / 4 / 5 / 6 / 7 Cues. Do not repeat Legacy tests above four Cues:
the slowdown is already known and Sparse is intended to remove that
limitation. Compare listening results and callback average / maximum /
over-budget. DVS software endpoint logs do not substitute for a physical
Dante receiver test.

The user separately confirmed Speed/Pitch and Volume Automation on Anna
ASTI and Sofia Rotaru. A real six-channel source file is deferred
because routing to the intended physical outputs has already been
verified. This is not a current Sparse blocker.

### 2. Playback Engine Selector: Stage 4.3b5 — Windows validation completed

Stage 4.3b5 implementation and Compile Fix1 / Fix2 are present in the
current source snapshot. Earlier E0425 / E0063 compile errors were fixed
by threading `playback_engine` through `ensure_device_output()`,
`handle_play_batch()` and `handle_command()`, and by updating the test
`WorkerEngineMetadata` fixture.

User-run Windows validation after `TaSQ_Compile_Warnings_Cleanup.patch`:

- `git apply --ignore-space-change --check` and apply — PASS.
- `cargo fmt --all` and `cargo fmt --all -- --check` — PASS.
- `cargo test` — 379 passed, 0 failed, 2 ignored.
- `cargo check --locked --all-targets` — PASS.
- `cargo clippy --locked --all-targets` — PASS; no warnings printed in the supplied log.
- `cargo build` — PASS.
- User confirmed the current build works in manual smoke testing.
- The old test project created in TaSQ 0.9.0 was opened by the current revision; compatibility of that specific project was confirmed by the user.

The supplied `logs(2).zip` shows Sparse Runtime enabled on DVS ASIO
(128 channels) and TASCAM US-366 ASIO (6 channels). Sparse + DirectSound
was deliberately attempted; the refusal stating that Sparse requires
ASIO is expected capability behavior, not a defect.

- `AppSettings.playback_engine` is the application default.
- `ProjectSettings.playback_engine` stores the current project's choice.
- Sparse Runtime on the current Windows build requires ASIO.
- Hidden Sparse → Legacy fallback is prohibited.
- Engine switching is permitted only after all Cue are stopped.
- The physical Dante receiver test and exhaustive two-project persistence /
  recovery scenarios should be recorded separately if performed; the DVS
  software endpoint is not a physical Dante receiver.

### 3. Live Cue Editing — Stage 19 (current functional work)

The following gaps were confirmed by the user and by source review of
`tasq4.3b5Complete.zip`:

- Editing Fade In / Fade Out while a Cue is Playing can reset the audible
  level instead of preserving the instantaneous gain.
- Waveform currently draws Fade In / Fade Out as linear line segments even
  when another `FadeCurve` is selected.
- Waveform Seek during Playing creates a replacement source and leaves it
  paused; the Cue does not automatically continue from the selected point.
- Loop Enable, Loop Start / End / Count and Audio Cue Start / End do not
  have dedicated runtime update commands for an already-playing Cue.
- Volume, Volume Automation, Speed / Pitch and routing / gain already have
  live update paths and must remain functional.

**Planned order:** Fade runtime update + curve-accurate Waveform; Playing
Seek; live Loop; live Start / End. The full Legacy / Sparse source audit is
recorded in the master checklist. Do not combine these into one large
patch. Runtime updates must not block or allocate in the audio render
callback.

### 4. Sparse Runtime: Stage 4.3b3 Fix2 pending Windows verification

Stage 4.3b2 Production Runtime Bridge and Stage 4.3b3 Rebased Fix1
passed user-run Windows validation. Stage 4.3b3 Fix1: 354 passed, 0
failed, 2 intentionally ignored; `cargo check` and `cargo build` passed.

The supplied Legacy / Sparse logs exposed two additional issues:

1.  An intentionally unavailable Focusrite Cue (Cue 9) could fail while
    the surrounding Auto-Continue chain still dispatched valid Dante
    Cues. Audio Fix2 preflights the complete automatic segment,
    including Group audio children and runtime Error states on
    downstream Audio / Play / Fade Cues and referenced Play / Fade audio
    targets. Known blocking issues stop the segment before the first
    playback command is dispatched.
2.  During Sparse GO-again replacement, cleanup could classify the
    incoming generation as a previous generation and retire it. Audio
    Fix2 preserves incoming/newer generations, fades only the latest
    previous generation, and retires older restart tails.

Audio Fix2 and UI Polish Fix1 apply sequentially to the exact uploaded
`tasq4.3b3fix1.zip` source archive. Windows compilation, focused tests
and manual reproduction are pending. Preflight does not provide a global
two-phase commit across independent Workers if an endpoint or decoder
fails only after a successful preflight.

Прототип Sparse Mixer прошёл отдельные тесты на синтетических
аудиосигналах. Stage 4.1 Runtime Contract и Stage 4.2a Runtime Command
Pump прошли пользовательские unit-тесты. Stage 4.2b1 bounded Reaper
handoff прошёл Windows-проверку: 7/7 новых тестов; полная suite --- 313
passed и 2 намеренно ignored. Stage 4.2b2 также принят после
Windows-проверки: Ownership 12/12; Reaper 7/7; Runtime Pump 12/12;
Runtime Contract 19/19; Sparse Mixer 11 passed, 1 ignored; полная suite
--- 325 passed, 0 failed, 2 ignored. Stage 4.2b3 также принят после
пользовательской Windows-проверки: Renderer 5/5; Runtime Pump 13/13;
Ownership 12/12; Reaper 7/7; Runtime Contract 19/19; Sparse Mixer 11
passed, 1 ignored; полная suite --- 331 passed, 0 failed, 2 ignored.
Stage 4.2b4 Lifecycle & Stress Testing также принят после
Windows-проверки: Renderer 9/9; Ownership 15/15; Reaper 7/7; Runtime
Pump 13/13; Runtime Contract 19/19; Sparse Mixer 11 passed, 1
intentionally ignored; полная suite --- 340 discovered, 338 passed, 0
failed, 2 intentionally ignored. `cargo fmt`, `cargo fmt --check`,
`cargo check` и `cargo build` прошли. Все эти модули подключаются только
в `#[cfg(test)]` и не участвуют в обычном воспроизведении TaSQ.

Stage 4.3a --- Sparse Cue Control Bridge --- принят после
пользовательской Windows-проверки Fix1: Reaper acknowledgement test
прошёл 20/20 запусков; Ownership --- 15/15; полная suite --- 342 passed,
0 failed, 2 intentionally ignored. `cargo check` и `cargo build` прошли.
Модули остаются test-only: production playback path не менялся. DVS
endpoint теперь открывается, но высокая многоканальная нагрузка и
физический Dante signal path требуют отдельной проверки.

Stage 4.3b1 Split Render / Control Ownership & Reaper ACK Bridge принят
после пользовательской Windows-проверки: Ownership 18/18; Reaper 7/7;
Runtime Contract 19/19; полная suite --- 345 passed, 0 failed, 2
intentionally ignored. `cargo fmt`, `cargo check` и `cargo build`
прошли.

Stage 4.3b2a Production Ownership Foundation также принят после Windows-
проверки. Contract, Reaper и split Render / Control Ownership входят в
production compilation, но не подключены к live playback. Объединяющий
compatibility facade остаётся test-only; Command Pump и Renderer пока не
подключены к рабочему Audio Engine.

Ручная проверка с физической Dante-системой выполнена пользователем. В
application/audio logs host output endpoint указан как Dante Virtual
Soundcard (x64) ASIO: 128 channels, 48 kHz, I24; размер callback buffer
--- 128 frames, период --- около 2.67 ms.

По слуховой оценке пользователя: при четырёх одновременно звучащих Cue
треска и искажений не было; при превышении четырёх Cue появились
слышимые артефакты. Это совпадает с резким ростом callback over-budget в
логах:

    Router active_instances   Average callback   Over-budget callbacks
  ------------------------- ------------------ -----------------------
                          3    1,690--2,042 us       9--11 per \~1,875
                          4        1,909.78 us      14 / 1,876 (0.75%)
                          5        2,582.39 us     856 / 1,665 (51.4%)
                          6        3,168.66 us   1,255 / 1,359 (92.3%)

Maximum callback processing time since stream open was 4,757 us. At five
instances the first severe-overload interval occurred before the first
Pause Selected command in the application log, making it the clearest
correlation with five concurrently running Cue. Later
`active_instances=6` samples include intervals after Pause commands;
this counter should be treated as the engine's instance count, not
automatically as a count of audibly playing Cue.

Performance summary for 449 s: system CPU avg 9.94%, p95 15.21%, max
22.14%; TaSQ process CPU avg 4.55%, p95 6.25%, max 12.50%; Audio Worker
CPU avg 1.99%, p95 6.51%, max 8.07%; TaSQ RAM avg 149.37 MB, max 222.81
MB; GUI p95 8 ms, max 16.53 ms, frames over 33 ms --- 0. Audio Worker
endpoint losses, recoveries and recovery failures --- 0. The backend
does not expose a reliable hardware underrun counter, so callback
over-budget is not itself a hardware underrun count. The user's audible
observation nevertheless confirms a real playback-quality problem above
four simultaneous Cue.

MP3 diagnostics: Symphonia logged `invalid main_data_begin` for
`ANNA ASTI - Звенит январская вьюга.mp3` while the source was armed at
`offset_frame=407925` (about 9.25 s at 44.1 kHz), with underflow by 200
bytes. Warnings were also logged for the Sofia Rotaru MP3 at non-zero
offsets and during loop processing. These warnings do not prove audible
corruption or a defect in TaSQ's output. The user reports hearing the
questionable Anna ASTI artifact on another device as well; the source
recording/file is therefore a plausible explanation, but the file itself
was not supplied for independent inspection.

The diagnostic performance report records zero MIDI batches/events and
zero OSC activity; this describes that log capture only. Separate
user-confirmed hardware tests established that MIDI Output commands are
received by Allen & Heath dLive S5000 + DM32 and OSC Output commands are
received by Resolume Arena. MIDI input/controller mapping through
`nanoKONTROL2` was not exercised in that performance capture. MIDI/OSC
Output are working subsystems and are outside the current Sparse
optimization scope.

Stage 4.3b2 Bridge теперь читает `PreparedCueSource.source_channels`;
исчезновение прежнего `dead_code` warning должно быть подтверждено
Windows `cargo check`. PATCH добавляет экспериментальное подключение
Sparse к ASIO endpoint только при `TASQ_SPARSE_RUNTIME=1`. Legacy
остаётся режимом по умолчанию. До Windows сборки, регрессионных тестов и
физической Dante-приёмки Sparse нельзя считать принятым, а callback
overload --- устранённым.

**Важно о количестве выходов:** 16 destinations --- обязательный
сценарий проверки маршрутизации, а не планируемый программный предел.
Искусственный лимит в 16 выходов не закладывается. Будущая реализация
должна ориентироваться на фактическое число выходных каналов выбранного
endpoint и ограничения его драйвера/backend. При этом поддержка
произвольного числа выходов пока не подтверждена: конфигурации выше 16
ещё предстоит проверить.

Следовательно: - Sparse Mixer не меняет работу DVS; проверка высокой
многоканальной нагрузки и физического Dante signal path остаётся
отдельной задачей; - unit-тесты test-only runtime не подтверждают
производительность реального ASIO/DVS playback; - интеграция, проверка
маршрутизации выше 16 выходов и аппаратные испытания остаются задачами
разработки.

#### Audio Device Recovery --- Event-Driven Monitor Fix1

**Status: focused Windows unit tests and selected physical recovery
regressions passed on TASCAM US-366 and Dante Virtual Soundcard.**

The user applied `Audio_Recovery_EventDriven_Fix1.patch` and ran
`cargo test device_registry::tests -- --nocapture`: 14 passed, 0 failed,
355 filtered out. The patch removes the two-second reconnect polling
loop, retains Windows Core Audio notifications through
`IMMNotificationClient`, and keeps a 60-second fallback scan. An
event-triggered refresh restarts the fallback deadline.

The later user-run Windows regression confirmed physical disconnect /
reconnect recovery on TASCAM US-366 and recovery of DVS after the five
attempts are exhausted, using `Refresh Devices` or the 60-second fallback
scan. This is not a guarantee for every ASIO driver or hardware model;
other interfaces and isolation from a separately running Global Output
remain additional regression scenarios. Generic ASIO device
identity/matching remains a separate unresolved task.

The focused test build also emitted a future-incompatible warning at
`src/ui/inspector.rs:148` for the `1.0` float literal. That file is
outside the Event-Driven Monitor Fix1 patch scope; track it as a
separate UI cleanup.

#### DVS ASIO runtime failure is not represented by Device Registry availability

Логи от 30.11.2026 показали, что при потере доступности DVS ASIO
Worker может завершиться с `event stream closed unexpectedly`, а
native output callback перестаёт продвигаться. В отличие от TASCAM
US-366, связанный Windows WASAPI/DirectSound endpoint removal event
может отсутствовать, поэтому ASIO endpoint остаётся `Available` в
Device Registry. Это не доказывает, что DVS в этот момент действительно
готов к работе.

Runtime Health Indicator Fix1 добавил runtime issue overlay по паре
backend + stable endpoint ID. `EndpointLost` /
`EndpointRecoveryFailed` показывают красную рамку у Cue, направленных на
потерянный endpoint, даже если его запись остаётся `Available`.
Пользователь подтвердил эту индикацию на Windows.

После исчерпания пяти попыток One-Shot Worker Probe позволяет повторно
проверить уже известный endpoint при `Refresh Devices` или очередном
60-second fallback scan. Пользователь подтвердил, что DVS
восстанавливается в обоих сценариях, а красная рамка снимается после
успешной инициализации. Probe не запускает ещё одну серию из пяти
попыток и не переинициализирует ASIO host глобально.

Остаётся проверить длительную стабильность и восстановление на других
виртуальных ASIO-драйверах, а также изоляцию дополнительного endpoint
от независимо работающего Global Output.

### 3. Межустройственная синхронизация

Синхронизация между независимыми аудиоустройствами с отдельными
аппаратными clock sources ещё не реализована как завершённая функция.

Не следует считать, что запуск Cue на разных устройствах гарантирует
долговременное совпадение фаз или отсутствие clock drift.

### 4. Совместимость аудиооборудования

TaSQ тестировалась на отдельных Windows-конфигурациях с ASIO, WASAPI и
DirectSound. Это не является сертификацией всех аудиоинтерфейсов,
драйверов, sample rates, buffer sizes и channel layouts.

#### Восстановление виртуального ASIO endpoint (Dante Virtual Soundcard)

После потери DVS Worker виртуальный ASIO endpoint может оставаться
`Available` в Device Registry, поэтому одного Windows arrival event
может быть недостаточно для начала нового recovery cycle после
исчерпания пяти попыток. One-shot Worker probe после завершённого
registry scan позволяет сделать одну изолированную попытку открыть уже
известный endpoint, не запуская новую серию из пяти попыток и не
переинициализируя глобально ASIO host.

Пользователь подтвердил на Windows, что после исчерпания пяти попыток
DVS восстанавливается через `Refresh Devices` или следующий 60-second
fallback scan; после успешной инициализации красная рамка ошибки
снимается. TASCAM US-366 также прошёл ручную disconnect / reconnect
проверку. Это подтверждает проверенные сценарии, но не гарантирует
совместимость со всеми ASIO-драйверами и виртуальными устройствами.

Перед использованием на шоу проверьте именно ту конфигурацию, которая
будет использоваться на площадке.

### 5. Платформы

Текущая Preview-версия ориентирована на Windows. Готовая macOS-версия в
рамках этой версии не заявляется.

### 6. Функции, которых пока нет в Preview

Следующие возможности находятся в разработке или ещё не реализованы:

-   Random Playback в Playlist Group;
-   Infinite Loop для Playlist Group;
-   Crossfade внутри Playlist Group;
-   Undo / Redo;
-   Waveform Seek без остановки воспроизведения;
-   Automatic Silence Trim;
-   открытие `.tsq` двойным щелчком через Windows file association;
-   Single Instance и передача проекта уже запущенному экземпляру;
-   улучшенный запрос имени при Save as Bundle;
-   MIDI Time Code (MTC) Output Cue;
-   Экспорт Text Score / Cue Sheet в PDF и DOCX;
-   Редактирование пользовательских шаблонов Text Score;
-   Native DSP Effects (Reverb, Delay, Compressor, Parametric Equalizer, Gate, Limiter) и
    Cue/Master Insert / Send / Return;
-   Generic MIDI Map Mode для назначения MIDI-сообщений на фейдеры,
    потенциометры, кнопки, команды и параметры эффектов.

Состояние функций: [FEATURES.md](FEATURES.md).

**Текущее MIDI Learn:** в Preview имеется `Settings > MIDI Control` с
Learn для девяти команд приложения (GO, Stop, Pause, Resume, Select
Next/Previous); захват поддерживает Note On и CC button messages.
Универсальное назначение непрерывных параметров, FX controls и отдельный
MIDI Map Mode ещё не реализованы.

### 7. Как сообщить о новой проблеме

При создании Issue укажите:

1.  Версию TaSQ.
2.  Версию Windows.
3.  Модель аудиоинтерфейса.
4.  Тип драйвера и его версию.
5.  Sample rate, buffer size и количество выходных каналов.
6.  Количество одновременно воспроизводимых Audio Cue.
7.  Точные шаги для повторения проблемы.
8.  Диагностические логи, если они доступны.

Перед публикацией удалите из логов личные данные, локальные пути и
сведения о конфиденциальных проектах.

------------------------------------------------------------------------

## English Version

This list describes the limitations known at the time Preview 0.9.1 was
prepared. It may change as testing and development continue.

### 1. Dante Virtual Soundcard: High Multichannel Load

**Status: the performance issue is confirmed and remains open.**

Earlier user tests showed playback slowdown as the number of
simultaneously active Audio Cues increased. In the new 2026-11-28
session, the user listened through the physical Dante system: no crackle
or distortion was heard with up to four simultaneously sounding Cues;
audible artifacts appeared above four.

The application/audio logs identify the host output endpoint as
`Dante Virtual Soundcard (x64)` over ASIO: 128 channels, 48 kHz, I24;
callback buffer 128 frames, approximately 2.67 ms per period. Callback
metrics show a sharp increase in processing load:

-   4 instances: 1,909.78 us average; 14/1,876 over-budget (0.75%);
-   5 instances: 2,582.39 us average; 856/1,665 over-budget (51.4%);
-   6 instances: 3,168.66 us average; 1,255/1,359 over-budget (92.3%);
-   maximum callback processing time --- 4,757 us.

The first severe-overload interval at five instances occurred before the
first Pause Selected command. Later six-instance windows include
intervals after Pause; `active_instances` is an engine-instance counter,
not necessarily the number of simultaneously audible Cues.

Over 449 s: System CPU avg 9.94%, TaSQ process CPU avg 4.55%, Audio
Worker CPU avg 1.99%; GUI frames over 33 ms --- 0. Audio Worker endpoint
losses, recoveries, and recovery failures --- 0. The backend exposes no
reliable hardware underrun counter. Zero endpoint-loss counters do not
negate callback overload or the user's report of audible artifacts.

**Recommendation / Stage 4.3b5 test scope:** Legacy is checked only up
to four Cues (four is the known boundary); do not repeat Legacy tests
above four because the slowdown is already established. Test Sparse at
1 / 4 / 5 / 6 / 7 Cues on the physical Dante system and compare listening
results plus callback average / maximum / over-budget metrics.

The user separately tested Speed/Pitch and Volume Automation on Anna
ASTI and Sofia Rotaru and confirmed that both work correctly; they are
not part of the current defect. A real six-channel source file is
deferred because the user has already verified routing to the intended
physical outputs. This is not a current Sparse Runtime acceptance gate.

### 2. Playback Engine Selector: Stage 4.3b5 — Windows validation completed

The Stage 4.3b5 implementation and Compile Fix1 / Fix2 are present in the
current source snapshot. Earlier E0425 / E0063 compile errors were fixed
by passing `playback_engine` through `ensure_device_output()`,
`handle_play_batch()` and `handle_command()`, and by updating the test
`WorkerEngineMetadata` fixture.

User-run Windows validation after `TaSQ_Compile_Warnings_Cleanup.patch`:

- `git apply --ignore-space-change --check` and apply — PASS.
- `cargo fmt --all` and `cargo fmt --all -- --check` — PASS.
- `cargo test` — 379 passed, 0 failed, 2 ignored.
- `cargo check --locked --all-targets` — PASS.
- `cargo clippy --locked --all-targets` — PASS; no warnings printed.
- `cargo build` — PASS.
- The user reported that the current build works in manual smoke testing.
- A test project created in TaSQ 0.9.0 was opened in the current revision;
  compatibility of that specific project was confirmed by the user.

The supplied `logs(2).zip` records Sparse Runtime on DVS ASIO
(128 channels) and TASCAM US-366 ASIO (6 channels). Sparse + DirectSound
was deliberately attempted; refusal stating that Sparse requires ASIO is
expected capability behavior, not a defect.

Sparse Runtime currently requires ASIO on Windows. Hidden Sparse → Legacy
fallback is prohibited. Engine switching is allowed only after all Cue
are stopped. Physical Dante receiver validation and exhaustive two-project
persistence / recovery scenarios should be tracked separately if performed;
a DVS software endpoint is not a physical Dante receiver.

### 3. Live Cue Editing — Stage 19 (current functional work)

The user reported and source review of `tasq4.3b5Complete.zip`
confirmed these gaps:

- Editing Fade In / Fade Out while a Cue is Playing can reset the audible
  level instead of preserving the instantaneous gain.
- Waveform currently draws Fade In / Fade Out as linear line segments even
  when another `FadeCurve` is selected.
- Waveform Seek during Playing creates a replacement source and leaves it
  paused; playback does not automatically continue from the selected point.
- Loop Enable, Loop Start / End / Count and Audio Cue Start / End have no
  dedicated runtime update commands for an already-playing Cue.
- Volume, Volume Automation, Speed / Pitch and routing / gain already have
  live update paths and must remain functional.

**Planned order:** Fade runtime update + curve-accurate Waveform; Playing
Seek; live Loop; live Start / End. The full Legacy / Sparse source audit is
recorded in the master checklist. Keep the changes in separate, testable
patches and do not block or allocate in the audio render callback.

### 4. Sparse Runtime: Stage 4.3b3 Fix2 Pending Windows Verification

Stage 4.3b2 Production Runtime Bridge and Stage 4.3b3 Rebased Fix1
passed user-run Windows validation. Stage 4.3b3 Fix1: 354 passed, 0
failed, 2 intentionally ignored; `cargo check` and `cargo build` passed.

The supplied Legacy / Sparse logs exposed two additional issues:

1.  An intentionally unavailable Focusrite Cue (Cue 9) could fail while
    the surrounding Auto-Continue chain still dispatched valid Dante
    Cues. Audio Fix2 preflights the complete automatic segment,
    including Group audio children and runtime Error states on
    downstream Audio / Play / Fade Cues and referenced Play / Fade audio
    targets. Known blocking issues stop the segment before the first
    playback command is dispatched.
2.  During Sparse GO-again replacement, cleanup could classify the
    incoming generation as a previous generation and retire it. Audio
    Fix2 preserves incoming/newer generations, fades only the latest
    previous generation, and retires older restart tails.

Audio Fix2 and UI Polish Fix1 apply sequentially to the exact uploaded
`tasq4.3b3fix1.zip` source archive. Windows compilation, focused tests
and manual reproduction are pending. Preflight does not provide a global
two-phase commit across independent Workers if an endpoint or decoder
fails only after a successful preflight.

The Sparse Mixer prototype has passed separate tests using synthetic
audio signals. The Stage 4.1 Runtime Contract and Stage 4.2a Runtime
Command Pump have passed user-run unit tests. The Stage 4.2b1 bounded
Reaper handoff passed user-run Windows validation: 7/7 new tests, with
313 passed and 2 intentionally ignored in the full suite. Stage 4.2b2
was also accepted after Windows validation: Ownership 12/12; Reaper 7/7;
Runtime Pump 12/12; Runtime Contract 19/19; Sparse Mixer 11 passed and 1
ignored; full suite 325 passed, 0 failed, and 2 ignored.
`cargo fmt --check`, `cargo check`, and `cargo build` succeeded. Stage
4.2b3 was also accepted after user-run Windows validation: Renderer 5/5;
Runtime Pump 13/13; Ownership 12/12; Reaper 7/7; Runtime Contract 19/19;
Sparse Mixer 11 passed, 1 ignored; full suite 331 passed, 0 failed, 2
ignored. Stage 4.2b4 Lifecycle & Stress Testing was also accepted after
user-run Windows validation: Renderer 9/9; Ownership 15/15; Reaper 7/7;
Runtime Pump 13/13; Runtime Contract 19/19; Sparse Mixer 11 passed and 1
intentionally ignored; full suite 340 discovered, 338 passed, 0 failed,
and 2 intentionally ignored. `cargo fmt`, `cargo fmt --check`,
`cargo check`, and `cargo build` succeeded. All these modules are
included only in `#[cfg(test)]` and do not participate in normal TaSQ
playback.

Stage 4.3a --- Sparse Cue Control Bridge --- was accepted after user-run
Windows validation of Fix1: the Reaper acknowledgement test passed 20
runs; Ownership passed 15/15; the full suite reported 342 passed, 0
failed, and 2 intentionally ignored. `cargo check` and `cargo build`
succeeded. The modules remain test-only: the production playback path is
unchanged. The DVS endpoint now opens, but high multichannel load and
the physical Dante signal path still require separate validation.

Stage 4.3b1 Split Render / Control Ownership & Reaper ACK Bridge was
accepted after user-run Windows validation: Ownership 18/18; Reaper 7/7;
Runtime Contract 19/19; the full suite reported 345 passed, 0 failed,
and 2 intentionally ignored. `cargo fmt`, `cargo check`, and
`cargo build` succeeded.

Stage 4.3b2a Production Ownership Foundation was also accepted after
Windows validation. The Contract, Reaper, and split Render / Control
Ownership foundations are included in production compilation, but are
not connected to live playback. The combined compatibility facade
remains test-only; Command Pump and Renderer are not yet connected to
the working Audio Engine.

The user completed a manual listening test through the physical Dante
system. The application/audio logs identify the host output endpoint as
Dante Virtual Soundcard (x64) ASIO: 128 channels, 48 kHz, I24; callback
buffer 128 frames, approximately 2.67 ms per period.

User-reported listening result: no crackle or distortion with up to four
simultaneously sounding Cues; audible artifacts appeared when the count
exceeded four. This matches the sharp increase in callback over-budget
metrics:

    Router active_instances   Average callback   Over-budget callbacks
  ------------------------- ------------------ -----------------------
                          3    1,690--2,042 us       9--11 per \~1,875
                          4        1,909.78 us      14 / 1,876 (0.75%)
                          5        2,582.39 us     856 / 1,665 (51.4%)
                          6        3,168.66 us   1,255 / 1,359 (92.3%)

Maximum callback processing time since stream open was 4,757 us. The
first severe-overload interval at five instances occurred before the
first Pause Selected command in the application log, making it the
clearest correlation with five concurrently running Cues. Later
`active_instances=6` samples include intervals after Pause commands;
this counter should be treated as the engine's instance count, not
automatically as a count of audibly playing Cues.

449-second performance summary: system CPU avg 9.94%, p95 15.21%, max
22.14%; TaSQ process CPU avg 4.55%, p95 6.25%, max 12.50%; Audio Worker
CPU avg 1.99%, p95 6.51%, max 8.07%; TaSQ RAM avg 149.37 MB, max 222.81
MB; GUI p95 8 ms, max 16.53 ms, frames over 33 ms --- 0. Audio Worker
endpoint losses, recoveries, and recovery failures --- 0. The backend
exposes no reliable hardware underrun counter, so callback over-budget
is not itself a hardware-underrun count. The user's audible observation
nevertheless confirms a real playback-quality problem above four
simultaneous Cues.

MP3 diagnostics: Symphonia logged `invalid main_data_begin` for
`ANNA ASTI - Звенит январская вьюга.mp3` while the source was armed at
`offset_frame=407925` (about 9.25 s at 44.1 kHz), with an underflow of
200 bytes. Warnings were also logged for the Sofia Rotaru MP3 at
non-zero offsets and during loop processing. These warnings do not prove
audible corruption or a TaSQ output defect. The user reports hearing the
questionable Anna ASTI artifact on another device as well; the source
recording/file is therefore a plausible explanation, but the file was
not supplied for independent inspection.

The diagnostic performance report records zero MIDI batches/events and
zero OSC activity; this describes that log capture only. Separate
user-confirmed hardware tests established that MIDI Output commands are
received by Allen & Heath dLive S5000 + DM32 and OSC Output commands are
received by Resolume Arena. MIDI input/controller mapping through
`nanoKONTROL2` was not exercised in that performance capture. MIDI/OSC
Output are working subsystems and are outside the current Sparse
optimization scope.

The Stage 4.3b2 Bridge now reads `PreparedCueSource.source_channels`;
the disappearance of the previous `dead_code` warning must be confirmed
by Windows `cargo check`. The patch adds an experimental Sparse path for
ASIO endpoints, enabled only with `TASQ_SPARSE_RUNTIME=1`. Legacy
remains the default. Sparse is not accepted and callback overload is not
considered fixed until Windows build, regression tests and physical
Dante listening pass.

**Output-count clarification:** 16 destinations are a mandatory routing
validation scenario, not an intended software limit. No artificial
16-output cap is planned. The future implementation should follow the
actual output-channel count exposed by the selected endpoint and its
driver/backend. However, support for arbitrary output counts has not
been verified; configurations above 16 still require testing.

Therefore: - Sparse Mixer does not change DVS operation; high
multichannel load and the physical Dante signal path still require
separate validation; - test-only runtime unit tests do not demonstrate
performance of real ASIO/DVS playback; - production integration, routing
tests above 16 outputs, and hardware validation remain development
tasks.

#### Audio Device Recovery --- Event-Driven Monitor Fix1

**Status: focused Windows unit tests and selected physical recovery
regressions passed on TASCAM US-366 and Dante Virtual Soundcard.**

The user applied `Audio_Recovery_EventDriven_Fix1.patch` and ran
`cargo test device_registry::tests -- --nocapture`: 14 passed, 0 failed,
355 filtered out. The patch removes the two-second reconnect polling
loop, retains Windows Core Audio notifications through
`IMMNotificationClient`, and keeps a 60-second fallback scan. An
event-triggered refresh restarts the fallback deadline.

This verifies only the selected registry-monitor unit tests. Physical
device removal/reconnection, Worker recovery across interfaces, Global
Output preservation, isolation of additional outputs, and the
no-auto-Resume rule still require manual regression. Generic ASIO device
identity/matching remains a separate unresolved task.

The focused test build also emitted a future-incompatible warning at
`src/ui/inspector.rs:148` for the `1.0` float literal. That file is
outside the Event-Driven Monitor Fix1 patch scope and should be handled
as a separate UI cleanup.

#### DVS ASIO runtime failure is not represented by Device Registry availability

The 30 November 2026 logs showed that after DVS becomes unavailable,
the ASIO Worker can exit with `event stream closed unexpectedly` while
the native output callback stops making progress. Unlike the TASCAM
US-366 case, a related Windows WASAPI/DirectSound endpoint-removal event
may be absent, so the ASIO endpoint can remain `Available` in the Device
Registry. That status alone does not prove that DVS is operational.

Runtime Health Indicator Fix1 added a runtime issue overlay keyed by
backend + stable endpoint ID. `EndpointLost` /
`EndpointRecoveryFailed` show the red outline on Cues routed to the lost
endpoint even when its registry entry remains `Available`. The user
confirmed this indication on Windows.

After the five attempts are exhausted, the One-Shot Worker Probe checks
the known endpoint again on `Refresh Devices` or the next 60-second
fallback scan. The user confirmed DVS recovery through both paths and
confirmed that the red outline clears after successful initialization.
The probe does not start another five-attempt series or globally
reinitialize the ASIO host.

Long-duration stability and recovery on other virtual ASIO drivers,
plus isolation of an additional endpoint from an independently running
Global Output, remain to be tested.

### 3. Inter-Device Synchronization

Synchronization between independent audio devices with separate hardware
clock sources is not yet implemented as a completed feature.

Starting Cues on different devices should not be assumed to guarantee
long-term phase alignment or freedom from clock drift.

### 4. Audio Hardware Compatibility

TaSQ has been tested on selected Windows configurations using ASIO,
WASAPI, and DirectSound. This is not certification of all audio
interfaces, drivers, sample rates, buffer sizes, or channel layouts.

#### Virtual ASIO endpoint recovery (Dante Virtual Soundcard)

After DVS Worker loss, the virtual ASIO endpoint may remain `Available`
in the Device Registry, so a Windows arrival event alone may not start a
new recovery cycle after the five attempts are exhausted. The one-shot
Worker probe after a completed registry scan makes one isolated attempt
to open the known endpoint; it does not start another five-attempt series
or globally reinitialize the ASIO host.

The user confirmed on Windows that DVS recovers after the five attempts
through `Refresh Devices` or the next 60-second fallback scan; the red
error outline clears after successful initialization. TASCAM US-366 also
passed manual disconnect / reconnect testing. These results confirm the
tested scenarios but do not guarantee compatibility with every ASIO
driver or virtual device.

Before using TaSQ in a show, test the exact configuration that will be
used at the venue.

### 5. Platforms

The current Preview version targets Windows. A finished macOS version is
not included in this release.

### 6. Features Not Yet Available in Preview

The following features are in development or have not yet been
implemented:

-   Random Playback in Playlist Group;
-   Infinite Loop for Playlist Group;
-   Crossfade inside Playlist Group;
-   Undo / Redo;
-   Waveform Seek without stopping playback;
-   Automatic Silence Trim;
-   opening `.tsq` files by double-click through Windows file
    association;
-   Single Instance and passing a project to an already running
    application;
-   improved project naming in Save as Bundle;
-   MIDI Time Code (MTC) Output Cue;
-   Text Score / Cue Sheet export to PDF and DOCX;
-   Editing custom Text Score templates;
-   Native DSP Effects (Reverb, Delay, Compressor, Parametric Equalizer, Gate, Limiter) and
    Cue/Master Insert / Send / Return;
-   Generic MIDI Map Mode for mapping MIDI messages to faders, knobs,
    buttons, commands, and effect parameters.

See [FEATURES.md](FEATURES.md) for feature status.

**Current MIDI Learn:** the Preview build includes
`Settings > MIDI Control` with Learn for nine application commands (GO,
Stop, Pause, Resume, Select Next/Previous); capture supports Note On and
CC button messages. Generic mapping of continuous parameters, FX
controls, and a dedicated MIDI Map Mode have not been implemented.

### 7. Reporting a New Issue

When creating an Issue, include:

1.  TaSQ version.
2.  Windows version.
3.  Audio interface model.
4.  Driver type and version.
5.  Sample rate, buffer size, and output channel count.
6.  Number of simultaneously playing Audio Cues.
7.  Exact steps to reproduce the problem.
8.  Diagnostic logs, if available.

Before publishing logs, remove personal data, local file paths, and
information about confidential projects.
