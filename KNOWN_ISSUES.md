# TaSQ --- известные проблемы и ограничения / Known Issues

**Язык / Language:** Русский ниже · English follows

## Русская версия

Этот список отражает известные на момент подготовки Preview 0.9.1
ограничения. Он может меняться по мере тестирования и разработки.

### 1. Dante Virtual Soundcard: callback overload — results after Sparse integration

**Status: the previous issue was not reproduced in the latest DVS ASIO test; final physical Dante regression is scheduled for Stage 4.3b5.**

Legacy Rodio previously showed playback slowdown and callback overload
with five or more simultaneous Cues. Historical DVS ASIO measurements
(128 channels, 48 kHz, I24, 128-frame buffer, approximately 2.67 ms)
recorded 856/1,665 over-budget callbacks at five instances and 1,255/1,359
at six; maximum callback processing time was 4,757 µs. These figures are
the pre-Sparse Legacy baseline.

After Stage 4.3b2, the user tested Legacy and Sparse through DVS ASIO with
1 / 4 / 5 / 6 / 7 simultaneously sounding Cues. No slowdown was observed
with Sparse, and synchronization was preserved. The supplied logs recorded
up to 24 `sparse_active_cues`; in one measured window callback average was
841.45 µs, maximum was 2573 µs, and over-budget callbacks were 0. This is
evidence from one DVS session, not proof of long-duration stability at 24
Cues or a guarantee across all ASIO/Dante drivers.

One Performance Monitor file in the archive was empty, so full CPU /
heartbeat statistics for the Sparse session could not be confirmed from it.
The backend also exposes no reliable hardware underrun counter.

**Next verification:** Stage 4.3b5 — repeat physical Dante testing with
Legacy and Sparse, including 4 / 5 / 6 / 7 Cues; verify listening results,
callback average / maximum / over-budget and long-run stability.

The user separately confirmed Speed/Pitch and Volume Automation on Anna
ASTI and Sofia Rotaru. A real six-channel source file is deferred because
routing to the intended physical outputs has already been verified. This
is not a current Sparse blocker.

### 2. Sparse Runtime: Stage 4.3b3 Fix2 pending Windows verification

Stage 4.3b2 Production Runtime Bridge and Stage 4.3b3 Rebased Fix1 passed
user-run Windows validation. Stage 4.3b3 Fix1: 354 passed, 0 failed,
2 intentionally ignored; `cargo check` and `cargo build` passed.

The supplied Legacy / Sparse logs exposed two additional issues:

1. An intentionally unavailable Focusrite Cue (Cue 9) could fail while the
   surrounding Auto-Continue chain still dispatched valid Dante Cues.
   Audio Fix2 preflights the complete automatic segment, including Group
   audio children and runtime Error states on downstream Audio / Play / Fade
   Cues and referenced Play / Fade audio targets. Known blocking issues stop
   the segment before the first playback command is dispatched.
2. During Sparse GO-again replacement, cleanup could classify the incoming
   generation as a previous generation and retire it. Audio Fix2 preserves
   incoming/newer generations, fades only the latest previous generation,
   and retires older restart tails.

Audio Fix2 and UI Polish Fix1 apply sequentially to the exact uploaded
`tasq4.3b3fix1.zip` source archive. Windows compilation, focused tests and manual
reproduction are pending. Preflight does not provide a global two-phase
commit across independent Workers if an endpoint or decoder fails only after
a successful preflight.

Прототип Sparse Mixer прошёл отдельные тесты на синтетических
аудиосигналах. Stage 4.1 Runtime Contract и Stage 4.2a Runtime Command
Pump прошли пользовательские unit-тесты. Stage 4.2b1 bounded Reaper
handoff прошёл Windows-проверку: 7/7 новых тестов; полная suite —
313 passed и 2 намеренно ignored. Stage 4.2b2 также принят после
Windows-проверки: Ownership 12/12; Reaper 7/7; Runtime Pump 12/12;
Runtime Contract 19/19; Sparse Mixer 11 passed, 1 ignored; полная suite —
325 passed, 0 failed, 2 ignored. Stage 4.2b3 также принят после
пользовательской Windows-проверки: Renderer 5/5; Runtime Pump 13/13;
Ownership 12/12; Reaper 7/7; Runtime Contract 19/19; Sparse Mixer
11 passed, 1 ignored; полная suite — 331 passed, 0 failed, 2 ignored.
Stage 4.2b4 Lifecycle & Stress Testing также принят после Windows-проверки:
Renderer 9/9; Ownership 15/15; Reaper 7/7; Runtime Pump 13/13; Runtime
Contract 19/19; Sparse Mixer 11 passed, 1 intentionally ignored; полная
suite — 340 discovered, 338 passed, 0 failed, 2 intentionally ignored.
`cargo fmt`, `cargo fmt --check`, `cargo check` и `cargo build` прошли.
Все эти модули подключаются только в `#[cfg(test)]` и не участвуют в
обычном воспроизведении TaSQ.

Stage 4.3a — Sparse Cue Control Bridge — принят после пользовательской
Windows-проверки Fix1: Reaper acknowledgement test прошёл 20/20 запусков;
Ownership — 15/15; полная suite — 342 passed, 0 failed, 2 intentionally
ignored. `cargo check` и `cargo build` прошли. Модули остаются test-only:
production playback path не менялся. DVS endpoint теперь открывается, но
высокая многоканальная нагрузка и физический Dante signal path требуют
отдельной проверки.

Stage 4.3b1 Split Render / Control Ownership & Reaper ACK Bridge принят
после пользовательской Windows-проверки: Ownership 18/18; Reaper 7/7;
Runtime Contract 19/19; полная suite — 345 passed, 0 failed,
2 intentionally ignored. `cargo fmt`, `cargo check` и `cargo build` прошли.

Stage 4.3b2a Production Ownership Foundation также принят после Windows-
проверки. Contract, Reaper и split Render / Control Ownership входят в
production compilation, но не подключены к live playback. Объединяющий
compatibility facade остаётся test-only; Command Pump и Renderer пока не
подключены к рабочему Audio Engine.

Ручная проверка с физической Dante-системой выполнена пользователем.
В application/audio logs host output endpoint указан как Dante Virtual
Soundcard (x64) ASIO: 128 channels, 48 kHz, I24; размер callback buffer —
128 frames, период — около 2.67 ms.

По слуховой оценке пользователя: при четырёх одновременно звучащих Cue
треска и искажений не было; при превышении четырёх Cue появились слышимые
артефакты. Это совпадает с резким ростом callback over-budget в логах:

| Router active_instances | Average callback | Over-budget callbacks |
|---:|---:|---:|
| 3 | 1,690–2,042 us | 9–11 per ~1,875 |
| 4 | 1,909.78 us | 14 / 1,876 (0.75%) |
| 5 | 2,582.39 us | 856 / 1,665 (51.4%) |
| 6 | 3,168.66 us | 1,255 / 1,359 (92.3%) |

Maximum callback processing time since stream open was 4,757 us. At five
instances the first severe-overload interval occurred before the first
Pause Selected command in the application log, making it the clearest
correlation with five concurrently running Cue. Later `active_instances=6`
samples include intervals after Pause commands; this counter should be
treated as the engine's instance count, not automatically as a count of
audibly playing Cue.

Performance summary for 449 s: system CPU avg 9.94%, p95 15.21%, max 22.14%;
TaSQ process CPU avg 4.55%, p95 6.25%, max 12.50%; Audio Worker CPU avg
1.99%, p95 6.51%, max 8.07%; TaSQ RAM avg 149.37 MB, max 222.81 MB; GUI
p95 8 ms, max 16.53 ms, frames over 33 ms — 0. Audio Worker endpoint losses,
recoveries and recovery failures — 0. The backend does not expose a reliable
hardware underrun counter, so callback over-budget is not itself a hardware
underrun count. The user's audible observation nevertheless confirms a
real playback-quality problem above four simultaneous Cue.

MP3 diagnostics: Symphonia logged `invalid main_data_begin` for
`ANNA ASTI - Звенит январская вьюга.mp3` while the source was armed at
`offset_frame=407925` (about 9.25 s at 44.1 kHz), with underflow by 200 bytes.
Warnings were also logged for the Sofia Rotaru MP3 at non-zero offsets and
during loop processing. These warnings do not prove audible corruption or
a defect in TaSQ's output. The user reports hearing the questionable Anna
ASTI artifact on another device as well; the source recording/file is
therefore a plausible explanation, but the file itself was not supplied
for independent inspection.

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
Sparse к ASIO endpoint только при `TASQ_SPARSE_RUNTIME=1`. Legacy остаётся режимом по умолчанию. До Windows
сборки, регрессионных тестов и физической Dante-приёмки Sparse нельзя
считать принятым, а callback overload — устранённым.

**Важно о количестве выходов:** 16 destinations — обязательный сценарий
проверки маршрутизации, а не планируемый программный предел. Искусственный
лимит в 16 выходов не закладывается. Будущая реализация должна
ориентироваться на фактическое число выходных каналов выбранного endpoint
и ограничения его драйвера/backend. При этом поддержка произвольного
числа выходов пока не подтверждена: конфигурации выше 16 ещё предстоит
проверить.

Следовательно:
- Sparse Mixer не меняет работу DVS; проверка высокой многоканальной нагрузки и физического Dante signal path остаётся отдельной задачей;
- unit-тесты test-only runtime не подтверждают производительность
  реального ASIO/DVS playback;
- интеграция, проверка маршрутизации выше 16 выходов и аппаратные
  испытания остаются задачами разработки.

#### Audio Device Recovery — Event-Driven Monitor Fix1

**Status: focused Windows unit tests passed; physical recovery regression remains open.**

The user applied `Audio_Recovery_EventDriven_Fix1.patch` and ran `cargo test device_registry::tests -- --nocapture`: 14 passed, 0 failed, 355 filtered out. The patch removes the two-second reconnect polling loop, retains Windows Core Audio notifications through `IMMNotificationClient`, and keeps a 60-second fallback scan. An event-triggered refresh restarts the fallback deadline.

This result verifies the selected registry-monitor unit tests only. It does not yet prove physical device removal/reconnection, correct Worker recovery on all interfaces, Global Output preservation, additional-output isolation, or the no-auto-Resume rule. Generic ASIO device identity/matching remains a separate unresolved task.

The focused test build also emitted a future-incompatible warning at `src/ui/inspector.rs:148` for the `1.0` float literal. That file is outside the Event-Driven Monitor Fix1 patch scope; track it as a separate UI cleanup.

#### DVS ASIO runtime failure is not represented by Device Registry availability

Новые логи от 30.11.2026 показывают, что при потере доступности DVS
ASIO Worker при повторном открытии может сообщать
`Selected ASIO endpoint ... no longer available` и
`AudioSM::init nChannels is 0`; отдельно зафиксирована остановка native
callback (`ASIO output callback made no progress for 753 ms`) и завершение
Worker с `event stream closed unexpectedly`. В отличие от TASCAM US-366,
в этих DVS логах не обнаружено связанного Windows WASAPI/DirectSound
endpoint removal event. Поэтому запись ASIO в реестре TaSQ может оставаться
`Available`, хотя это не доказывает, что Windows считает DVS рабочим.

Ранее красная рамка Cue List зависела от Device Registry availability и
не учитывала runtime health Audio Worker. Из-за этого ошибка попадала в
логи, но не всегда отображалась на Cue, маршрутизированных на DVS.
Подготовлен Runtime Health Indicator Fix1: Cue List дополнительно
учитывает `EndpointLost` / `EndpointRecoveryFailed`, а runtime issue
снимается после `EndpointRecovered`. Изменение пока не прошло Windows
проверку и не считается принятым.

В приложенных сессиях `affected_cues=0` зафиксировано после `Stop All`,
когда активных Cue owners уже не было. Это не подтверждает потерю
активного Cue Error update; отдельная проверка должна подтвердить
красную рамку на остановленных Cue, назначенных на DVS.
В той же сессии автоматические пять попыток закончились в
17:20:49.728. В приложенных логах нет последующего Windows Core Audio
arrival event для DVS. Пользовательский GO поступил в 17:21:22.869,
`EndpointRecovered` пришёл в 17:21:23.860, а фактический старт Cue —
в 17:21:23.893. Это примерно 991 ms от GO до Worker recovery и около
1.02 s до audio start. Следующий GO после восстановления Worker
(17:21:35.599) дал фактический старт около 19 ms спустя. Значит,
наблюдаемая задержка связана с тем, что GO запускает новый Worker recovery
cycle после исчерпания попыток, а не с постоянной задержкой каждого Cue.

Текущий 60-секундный fallback сканирует WASAPI/DirectSound, но намеренно
не переинициализирует ASIO host. Для DVS без Windows arrival event
автоматическое обнаружение возвращения после пяти попыток остаётся
открытым. Нужно отдельно спроектировать безопасный ASIO probe / re-discovery,
который не конфликтует с другим активным ASIO Worker. Не включать
периодический ASIO scan без такой защиты.


### 3. Межустройственная синхронизация

Синхронизация между независимыми аудиоустройствами с отдельными
аппаратными clock sources ещё не реализована как завершённая функция.

Не следует считать, что запуск Cue на разных устройствах гарантирует
долговременное совпадение фаз или отсутствие clock drift.

### 4. Совместимость аудиооборудования

TaSQ тестировалась на отдельных Windows-конфигурациях с ASIO, WASAPI и
DirectSound. Это не является сертификацией всех аудиоинтерфейсов,
драйверов, sample rates, buffer sizes и channel layouts.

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
-   Native DSP Effects (Reverb, Delay, Compressor, Gate, Limiter) и
    Cue/Master Insert / Send / Return;
-   Generic MIDI Map Mode для назначения MIDI-сообщений на фейдеры,
    потенциометры, кнопки, команды и параметры эффектов.

Состояние функций: [FEATURES.md](FEATURES.md).

**Текущее MIDI Learn:** в Preview имеется `Settings > MIDI Control`
с Learn для девяти команд приложения (GO, Stop, Pause, Resume,
Select Next/Previous); захват поддерживает Note On и CC button messages.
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

Earlier user tests showed playback slowdown as the number of simultaneously
active Audio Cues increased. In the new 2026-11-28 session, the user
listened through the physical Dante system: no crackle or distortion was
heard with up to four simultaneously sounding Cues; audible artifacts
appeared above four.

The application/audio logs identify the host output endpoint as
`Dante Virtual Soundcard (x64)` over ASIO: 128 channels, 48 kHz, I24;
callback buffer 128 frames, approximately 2.67 ms per period. Callback
metrics show a sharp increase in processing load:

- 4 instances: 1,909.78 us average; 14/1,876 over-budget (0.75%);
- 5 instances: 2,582.39 us average; 856/1,665 over-budget (51.4%);
- 6 instances: 3,168.66 us average; 1,255/1,359 over-budget (92.3%);
- maximum callback processing time — 4,757 us.

The first severe-overload interval at five instances occurred before the
first Pause Selected command. Later six-instance windows include intervals
after Pause; `active_instances` is an engine-instance counter, not
necessarily the number of simultaneously audible Cues.

Over 449 s: System CPU avg 9.94%, TaSQ process CPU avg 4.55%, Audio Worker
CPU avg 1.99%; GUI frames over 33 ms — 0. Audio Worker endpoint losses,
recoveries, and recovery failures — 0. The backend exposes no reliable
hardware underrun counter. Zero endpoint-loss counters do not negate
callback overload or the user's report of audible artifacts.

**Recommendation:** do not treat playback of five or more simultaneous
Cues as stable until callback overload is resolved. Repeat the physical
Dante test with 4 / 5 / 6 / 7 Cues after optimization.

The user separately tested Speed/Pitch and Volume Automation on Anna ASTI
and Sofia Rotaru and confirmed that both work correctly; they are not part
of the current defect. A real six-channel source file is deferred because
the user has already verified routing to the intended physical outputs.
This is not a current Sparse Runtime acceptance gate.

### 2. Sparse Runtime: Stage 4.3b3 Fix2 Pending Windows Verification

Stage 4.3b2 Production Runtime Bridge and Stage 4.3b3 Rebased Fix1 passed
user-run Windows validation. Stage 4.3b3 Fix1: 354 passed, 0 failed,
2 intentionally ignored; `cargo check` and `cargo build` passed.

The supplied Legacy / Sparse logs exposed two additional issues:

1. An intentionally unavailable Focusrite Cue (Cue 9) could fail while the
   surrounding Auto-Continue chain still dispatched valid Dante Cues.
   Audio Fix2 preflights the complete automatic segment, including Group
   audio children and runtime Error states on downstream Audio / Play / Fade
   Cues and referenced Play / Fade audio targets. Known blocking issues stop
   the segment before the first playback command is dispatched.
2. During Sparse GO-again replacement, cleanup could classify the incoming
   generation as a previous generation and retire it. Audio Fix2 preserves
   incoming/newer generations, fades only the latest previous generation,
   and retires older restart tails.

Audio Fix2 and UI Polish Fix1 apply sequentially to the exact uploaded
`tasq4.3b3fix1.zip` source archive. Windows compilation, focused tests and manual
reproduction are pending. Preflight does not provide a global two-phase
commit across independent Workers if an endpoint or decoder fails only after
a successful preflight.

The Sparse Mixer prototype has passed separate tests using synthetic
audio signals. The Stage 4.1 Runtime Contract and Stage 4.2a Runtime
Command Pump have passed user-run unit tests. The Stage 4.2b1 bounded
Reaper handoff passed user-run Windows validation: 7/7 new tests, with
313 passed and 2 intentionally ignored in the full suite. Stage 4.2b2 was
also accepted after Windows validation: Ownership 12/12; Reaper 7/7;
Runtime Pump 12/12; Runtime Contract 19/19; Sparse Mixer 11 passed and
1 ignored; full suite 325 passed, 0 failed, and 2 ignored. `cargo fmt
--check`, `cargo check`, and `cargo build` succeeded. Stage 4.2b3 was
also accepted after user-run Windows validation: Renderer 5/5; Runtime
Pump 13/13; Ownership 12/12; Reaper 7/7; Runtime Contract 19/19; Sparse
Mixer 11 passed, 1 ignored; full suite 331 passed, 0 failed, 2 ignored.
Stage 4.2b4 Lifecycle & Stress Testing was also accepted after
user-run Windows validation: Renderer 9/9; Ownership 15/15; Reaper 7/7;
Runtime Pump 13/13; Runtime Contract 19/19; Sparse Mixer 11 passed and
1 intentionally ignored; full suite 340 discovered, 338 passed, 0 failed,
and 2 intentionally ignored. `cargo fmt`, `cargo fmt --check`, `cargo check`,
and `cargo build` succeeded. All these modules are included only in
`#[cfg(test)]` and do not participate in normal TaSQ playback.

Stage 4.3a — Sparse Cue Control Bridge — was accepted after user-run
Windows validation of Fix1: the Reaper acknowledgement test passed 20
runs; Ownership passed 15/15; the full suite reported 342 passed, 0 failed,
and 2 intentionally ignored. `cargo check` and `cargo build` succeeded.
The modules remain test-only: the production playback path is unchanged.
The DVS endpoint now opens, but high multichannel load and the physical
Dante signal path still require separate validation.

Stage 4.3b1 Split Render / Control Ownership & Reaper ACK Bridge was
accepted after user-run Windows validation: Ownership 18/18; Reaper 7/7;
Runtime Contract 19/19; the full suite reported 345 passed, 0 failed, and
2 intentionally ignored. `cargo fmt`, `cargo check`, and `cargo build`
succeeded.

Stage 4.3b2a Production Ownership Foundation was also accepted after
Windows validation. The Contract, Reaper, and split Render / Control
Ownership foundations are included in production compilation, but are not
connected to live playback. The combined compatibility facade remains
test-only; Command Pump and Renderer are not yet connected to the working
Audio Engine.

The user completed a manual listening test through the physical Dante
system. The application/audio logs identify the host output endpoint as
Dante Virtual Soundcard (x64) ASIO: 128 channels, 48 kHz, I24; callback
buffer 128 frames, approximately 2.67 ms per period.

User-reported listening result: no crackle or distortion with up to four
simultaneously sounding Cues; audible artifacts appeared when the count
exceeded four. This matches the sharp increase in callback over-budget
metrics:

| Router active_instances | Average callback | Over-budget callbacks |
|---:|---:|---:|
| 3 | 1,690–2,042 us | 9–11 per ~1,875 |
| 4 | 1,909.78 us | 14 / 1,876 (0.75%) |
| 5 | 2,582.39 us | 856 / 1,665 (51.4%) |
| 6 | 3,168.66 us | 1,255 / 1,359 (92.3%) |

Maximum callback processing time since stream open was 4,757 us. The first
severe-overload interval at five instances occurred before the first
Pause Selected command in the application log, making it the clearest
correlation with five concurrently running Cues. Later
`active_instances=6` samples include intervals after Pause commands; this
counter should be treated as the engine's instance count, not automatically
as a count of audibly playing Cues.

449-second performance summary: system CPU avg 9.94%, p95 15.21%, max
22.14%; TaSQ process CPU avg 4.55%, p95 6.25%, max 12.50%; Audio Worker
CPU avg 1.99%, p95 6.51%, max 8.07%; TaSQ RAM avg 149.37 MB, max
222.81 MB; GUI p95 8 ms, max 16.53 ms, frames over 33 ms — 0. Audio Worker
endpoint losses, recoveries, and recovery failures — 0. The backend exposes
no reliable hardware underrun counter, so callback over-budget is not itself
a hardware-underrun count. The user's audible observation nevertheless
confirms a real playback-quality problem above four simultaneous Cues.

MP3 diagnostics: Symphonia logged `invalid main_data_begin` for
`ANNA ASTI - Звенит январская вьюга.mp3` while the source was armed at
`offset_frame=407925` (about 9.25 s at 44.1 kHz), with an underflow of
200 bytes. Warnings were also logged for the Sofia Rotaru MP3 at non-zero
offsets and during loop processing. These warnings do not prove audible
corruption or a TaSQ output defect. The user reports hearing the questionable
Anna ASTI artifact on another device as well; the source recording/file is
therefore a plausible explanation, but the file was not supplied for
independent inspection.

The diagnostic performance report records zero MIDI batches/events and
zero OSC activity; this describes that log capture only. Separate
user-confirmed hardware tests established that MIDI Output commands are
received by Allen & Heath dLive S5000 + DM32 and OSC Output commands are
received by Resolume Arena. MIDI input/controller mapping through
`nanoKONTROL2` was not exercised in that performance capture. MIDI/OSC
Output are working subsystems and are outside the current Sparse
optimization scope.

The Stage 4.3b2 Bridge now reads `PreparedCueSource.source_channels`;
the disappearance of the previous `dead_code` warning must be confirmed by
Windows `cargo check`. The patch adds an experimental Sparse path for ASIO
endpoints, enabled only with `TASQ_SPARSE_RUNTIME=1`.
Legacy remains the default. Sparse is not accepted and callback overload is
not considered fixed until Windows build, regression tests and physical
Dante listening pass.

**Output-count clarification:** 16 destinations are a mandatory routing
validation scenario, not an intended software limit. No artificial
16-output cap is planned. The future implementation should follow the
actual output-channel count exposed by the selected endpoint and its
driver/backend. However, support for arbitrary output counts has not
been verified; configurations above 16 still require testing.

Therefore:
- Sparse Mixer does not change DVS operation; high multichannel load and the physical Dante signal path still require separate validation;
- test-only runtime unit tests do not demonstrate performance of real
  ASIO/DVS playback;
- production integration, routing tests above 16 outputs, and hardware
  validation remain development tasks.

#### Audio Device Recovery — Event-Driven Monitor Fix1

**Status: focused Windows unit tests passed; physical recovery regression remains open.**

The user applied `Audio_Recovery_EventDriven_Fix1.patch` and ran `cargo test device_registry::tests -- --nocapture`: 14 passed, 0 failed, 355 filtered out. The patch removes the two-second reconnect polling loop, retains Windows Core Audio notifications through `IMMNotificationClient`, and keeps a 60-second fallback scan. An event-triggered refresh restarts the fallback deadline.

This verifies only the selected registry-monitor unit tests. Physical device removal/reconnection, Worker recovery across interfaces, Global Output preservation, isolation of additional outputs, and the no-auto-Resume rule still require manual regression. Generic ASIO device identity/matching remains a separate unresolved task.

The focused test build also emitted a future-incompatible warning at `src/ui/inspector.rs:148` for the `1.0` float literal. That file is outside the Event-Driven Monitor Fix1 patch scope and should be handled as a separate UI cleanup.

#### DVS ASIO runtime failure is not represented by Device Registry availability

The 30 November 2026 logs show DVS recovery attempts reporting
`Selected ASIO endpoint ... no longer available` and
`AudioSM::init nChannels is 0`. They also record the native callback stopping
its progress (`ASIO output callback made no progress for 753 ms`), followed
by Worker exit with `event stream closed unexpectedly`. Unlike the TASCAM
US-366 test, these DVS logs do not show a related Windows
WASAPI/DirectSound endpoint-removal event. TaSQ's ASIO registry record can
therefore remain `Available`; this does not prove that Windows itself
considers DVS operational.

Previously, the Cue List red outline depended on Device Registry availability
and did not include Audio Worker runtime health. The failure was logged, but
Cues routed to DVS did not always receive the red output-issue outline.
Runtime Health Indicator Fix1 has been prepared: the Cue List also considers
`EndpointLost` / `EndpointRecoveryFailed`, and clears the runtime issue after
`EndpointRecovered`. Windows verification is still pending; this is not yet
an accepted fix.

In the supplied sessions, `affected_cues=0` occurred after `Stop All`, when no
active Cue owners remained. This does not prove that an active Cue Error update
was missed; manual verification must separately confirm that stopped Cues
routed to DVS receive the red outline.
In the same session, the five automatic attempts were exhausted at
17:20:49.728. The supplied logs contain no subsequent Windows Core Audio
arrival event for DVS. Operator GO arrived at 17:21:22.869,
`EndpointRecovered` at 17:21:23.860, and actual Cue output started at
17:21:23.893. That is about 991 ms from GO to Worker recovery and about
1.02 s to audio start. A later GO after the Worker was ready
(17:21:35.599) reached actual audio start about 19 ms later. The observed
delay is therefore associated with GO starting a new Worker recovery cycle
after the retry budget was exhausted, not a fixed delay on every Cue.

The current 60-second fallback scans WASAPI/DirectSound but intentionally
does not reinitialize the ASIO host. Automatic DVS rediscovery after the
five attempts, when no Windows arrival event is reported, remains open.
A safe ASIO probe / rediscovery path must be designed without conflicting
with another active ASIO Worker. Do not enable periodic ASIO scanning until
that protection is designed and tested.

### 3. Inter-Device Synchronization

Synchronization between independent audio devices with separate hardware
clock sources is not yet implemented as a completed feature.

Starting Cues on different devices should not be assumed to guarantee
long-term phase alignment or freedom from clock drift.

### 4. Audio Hardware Compatibility

TaSQ has been tested on selected Windows configurations using ASIO,
WASAPI, and DirectSound. This is not certification of all audio
interfaces, drivers, sample rates, buffer sizes, or channel layouts.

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
-   Native DSP Effects (Reverb, Delay, Compressor, Gate, Limiter) and
    Cue/Master Insert / Send / Return;
-   Generic MIDI Map Mode for mapping MIDI messages to faders, knobs,
    buttons, commands, and effect parameters.

See [FEATURES.md](FEATURES.md) for feature status.

**Current MIDI Learn:** the Preview build includes `Settings > MIDI Control`
with Learn for nine application commands (GO, Stop, Pause, Resume,
Select Next/Previous); capture supports Note On and CC button messages.
Generic mapping of continuous parameters, FX controls, and a dedicated
MIDI Map Mode have not been implemented.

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
