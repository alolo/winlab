# TaSQ --- Theatre Show Cue

**Язык / Language:** Русский ниже · English follows

## Русская версия

**TaSQ** --- программа для управления Cue и последовательностями событий
во время театральных, концертных и других live-мероприятий.

**Версия:** `0.9.1 Preview`\
**Платформа:** Windows\
**Статус:** предварительная версия для тестирования и сбора обратной
связи.

TaSQ развивается как инструмент для управления аудиовоспроизведением,
группами событий, MIDI- и OSC-командами. Программа находится в активной
разработке. Перед использованием на ответственном мероприятии необходимо
проверить её на собственном оборудовании и на копии рабочего проекта.

### Возможности

-   Управление аудиособытиями (Audio Cue).
-   Группы и последовательности событий.
-   Режимы Normal, Playlist, All Cues и Timeline.
-   Auto-Continue и Auto-Follow для автоматического перехода между
    событиями и группами.
-   Одновременное воспроизведение нескольких Audio Cue.
-   Infinite Loop, Pause / Resume, Stop и StopFade.
-   Громкость, маршрутизация и автоматизация параметров воспроизведения.
-   MIDI Output и OSC Output.
-   MIDI Time Code (MTC) Output Cue запланирован, но в версии 0.9.1
    Preview ещё не реализован.
-   Экспорт текстовой партитуры в PDF/DOCX и редактирование шаблонов экспорта запланированы, но пока не реализованы.
-   Собственные DSP-эффекты (Reverb, Delay, Compressor, Gate, Limiter),
    FX Insert / Send / Return и универсальный MIDI Map Mode находятся
    в дорожной карте и пока не реализованы.

Подробное состояние функций и границы проведённого тестирования см. в
[FEATURES.md](FEATURES.md).

### Состояние разработки

Текущий Audio Recovery Event-Driven Monitor Fix1 применён пользователем на Windows: focused tests `device_registry::tests` — 14 passed, 0 failed. После потери устройства двухсекундный reconnect polling удалён; Windows Core Audio events запускают немедленное сканирование, а 60-секундная резервная проверка сохранена. Полная suite и физический hot-plug regression ещё ожидаются. Это не означает, что универсальное сопоставление всех ASIO-драйверов или весь сценарий восстановления аудиомаршрутов уже принят.

TaSQ 0.9.1 планируется как **Preview Release**, а не как универсально
подтверждённая production-stable версия.

Известные ограничения и незавершённые функции перечислены отдельно:

-   [KNOWN_ISSUES.md](KNOWN_ISSUES.md) --- известные проблемы и
    ограничения.
-   [FEATURES.md](FEATURES.md) --- что уже работает и что находится в
    разработке.
-   [CHANGELOG.md](CHANGELOG.md) --- история изменений по версиям.

Ранее на Legacy Rodio при высокой многоканальной нагрузке через Dante
Virtual Soundcard наблюдался callback overload и замедление воспроизведения.
Stage 4.3b2 подключил Sparse Renderer к общему ASIO endpoint mixer.
После Windows-сборки и 348 успешных автоматических тестов пользователь
проверил Legacy и Sparse через DVS ASIO при 1, 4, 5, 6 и 7 одновременно
звучащих Cue: замедления не наблюдалось, синхронизация сохранилась.
В логах Sparse зафиксировано до 24 активных Cue; в одном измеренном окне
callback average составил 841.45 µs, maximum — 2573 µs, over-budget —
0. Legacy остаётся режимом по умолчанию; Sparse включается для ASIO через
`TASQ_SPARSE_RUNTIME=1`. Финальная аппаратная регрессия на физической Dante
системе остаётся в Stage 4.3b5; эти результаты не являются гарантией для
любой конфигурации оборудования.

Stage 4.3b3 Atomic PlayBatch + UI Polish v53 прошли Windows compilation и
автоматические тесты после Rebased Fix1: 354 passed, 0 failed, 2 ignored;
`cargo check` и `cargo build` — PASS. В последующих Legacy / Sparse логах
выявлены два дефекта: Auto-Continue продолжал запуск при известной ошибке
Cue, а Sparse GO-again cleanup мог остановить incoming generation.
Подготовлены отдельный Audio Fix2 и UI Polish Fix1. UI включает ручное
изменение размера Inspector Notes и внутреннюю прокрутку текста. Оба PATCH
последовательно применяются к `tasq4.3b3fix1.zip`; Windows compile/tests и ручная
приёмка после них ожидаются.
 Stage 4.2b1, 4.2b2 и 4.2b3
ранее прошли пользовательские Windows-проверки. Stage 4.2b4 — test-only
Lifecycle & Stress Testing — также принят после Windows-проверки:
Renderer — 9/9; Ownership — 15/15; Reaper — 7/7; Runtime Pump — 13/13;
Runtime Contract — 19/19; Sparse Mixer — 11 passed, 1 intentionally
ignored. Полная suite: 340 discovered, 338 passed, 0 failed,
2 intentionally ignored. `cargo fmt`, `cargo fmt --check`, `cargo check`
и `cargo build` завершились успешно. Эти этапы остаются вне обычного
воспроизведения: production Audio Engine и поведение DVS не менялись;
проблема DVS не считается исправленной.

Stage 4.3a — test-only Sparse Cue Control Bridge — принят после
пользовательской Windows-проверки Fix1: Reaper acknowledgement test
прошёл 20/20 последовательных запусков; Ownership — 15/15; полная suite —
342 passed, 0 failed, 2 intentionally ignored. `cargo check` и
`cargo build` завершились успешно. Этап проверяет control contract для
будущего Sparse Renderer, но остаётся test-only: production Audio Engine
и обычное воспроизведение не менялись. Это не исправление DVS.

Stage 4.3b1 — Split Render / Control Ownership & Reaper ACK Bridge —
принят после пользовательской Windows-проверки: `sparse_runtime_ownership`
18/18; `sparse_runtime_reaper` 7/7; `sparse_runtime_contract` 19/19;
полная suite — 345 passed, 0 failed, 2 intentionally ignored. Форматирование,
`cargo check` и `cargo build` прошли.

Stage 4.3b2a — Production Ownership Foundation — также принят после
Windows-проверки. Contract, Reaper и split Render / Control Ownership
переведены в production compilation; объединяющий `CueSourceOwnership`
compatibility facade остаётся test-only. Command Pump, Renderer и Cue
Control пока не подключены к обычному воспроизведению. Полная suite —
345 passed, 0 failed, 2 intentionally ignored; `cargo fmt`, `cargo check`
и `cargo build` прошли.

Stage 4.3b2b — Source Preparation Pipeline — passed automated Windows
validation: source preparation 2/2; Channel Router 44/44; Time/Pitch 13/13;
full suite 347 passed, 0 failed, and 2 intentionally ignored.
`cargo fmt --all -- --check`, `cargo check`, and `cargo build` passed;
check/build emitted one `dead_code` warning for the currently unread
`PreparedCueSource.source_channels` field at the b2b stage. The 4.3b2
Production Runtime Bridge now consumes this field; Windows `cargo check`
must confirm the previous warning is cleared. Manual playback testing
through the Dante system confirmed clean output up to four simultaneous Cues and
audible crackle/distortion above four. Callback processing exceeded its
2.67 ms budget in 856/1,665 callbacks at five instances and 1,255/1,359
callbacks at six instances; the maximum was 4.757 ms. Endpoint losses,
recoveries, and recovery failures remained zero; the backend has no
reliable hardware underrun counter. Speed/Pitch and Volume Automation were separately confirmed by the user
as working correctly on Anna ASTI and Sofia Rotaru. A real six-channel
source file is deferred: routing to the intended physical outputs was
already verified, so six-channel file playback is not a current acceptance
gate. The Anna ASTI MP3 warning was logged at a non-zero source offset;
the user also heard the suspected artifact on another device, so a
source-media issue is plausible but unverified. The diagnostic
performance report recorded zero MIDI batches/events and zero OSC activity;
this describes that log capture only. Separate user-confirmed hardware
checks established that TaSQ MIDI Output commands are received by the
Allen & Heath dLive S5000 with DM32, and OSC Output commands are received
by Resolume Arena. MIDI input/controller mapping through `nanoKONTROL2`
was not exercised in that performance capture. MIDI/OSC output are working
subsystems and are outside the Sparse optimization scope. Earlier Legacy Rodio tests showed callback overload and playback slowdown
under high multichannel Dante Virtual Soundcard load. Stage 4.3b2 connected
the Sparse Renderer to the shared ASIO endpoint mixer. After Windows
compilation and 348 passing automated tests, the user tested Legacy and
Sparse through DVS ASIO with 1, 4, 5, 6 and 7 simultaneously sounding Cues:
no slowdown was observed and synchronization was preserved. Sparse logs
recorded up to 24 active Cues; in one measured window callback average was
841.45 µs, maximum was 2573 µs, and over-budget callbacks were 0. Legacy
remains the default path; Sparse is enabled for ASIO only by setting
`TASQ_SPARSE_RUNTIME=1`. Final hardware regression on the physical Dante
system remains in Stage 4.3b5; these results are not a guarantee for every
hardware configuration.

**About routing scalability:** 16 output destinations are a mandatory
validation scenario for the planned Sparse Mixer, not a software maximum.
No artificial 16-output cap is intended. The number of available
destinations should follow the output channels exposed by the selected
endpoint and its driver/backend. This is an architectural development
goal, not a verified capability of the current Preview build; higher
channel counts still require dedicated testing.

### Future Roadmap

Planned work includes native cross-platform DSP effects (Reverb, Delay,
Compressor, Gate, and Limiter); Cue and Master Bus Insert / Send / Return
routing; Reverb/Delay tails that continue after a source Cue reaches
natural EOF; and a controller-independent MIDI Map Mode for faders,
knobs, buttons, commands, and effect parameters. The design is not tied
to a specific controller brand. Gated Reverb and MIDI panning are outside
the current scope. These features are not available in Preview 0.9.1.

### Before Using TaSQ

1.  Start with a test project.
2.  Verify your audio interface, driver, sample rate, buffer size, and
    routing.
3.  Test GO, Stop, Pause / Resume, Loop, and automation.
4.  Keep backup copies of your projects.
5.  Do not use a Preview build as the sole playback system for a
    critical show without testing it on the exact target configuration.

Testing selected audio interfaces does not guarantee compatibility with
every device or driver version.

### Reporting an Issue

When reporting a problem, please include:

-   TaSQ and Windows versions;
-   audio interface model and driver version;
-   driver type: ASIO, WASAPI, or DirectSound;
-   sample rate, buffer size, and output channel count;
-   number of simultaneously playing Audio Cues;
-   steps required to reproduce the issue;
-   TaSQ diagnostic logs, if available.

Do not publish confidential show files, personal information, or audio
materials that you do not have permission to distribute.

### License and Distribution

Use and distribution are governed by the license published in the
repository. If no license file is present, do not assume that the source
code may be freely used, modified, or redistributed.
