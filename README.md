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
-   Экспорт текстовой партитуры в PDF/DOCX и редактирование шаблонов
    экспорта запланированы, но пока не реализованы.
-   Собственные DSP-эффекты (Reverb, Delay, Compressor, Gate, Limiter),
    FX Insert / Send / Return и универсальный MIDI Map Mode находятся в
    дорожной карте и пока не реализованы.

Подробное состояние функций и границы проведённого тестирования см. в
[FEATURES.md](FEATURES.md).

### Состояние разработки

Audio Recovery Event-Driven Monitor Fix1, Runtime Health Indicator Fix1 и
ASIO Recovery One-Shot Probe применены и прошли пользовательскую
Windows-проверку. TASCAM US-366 корректно показывает потерю устройства
и восстанавливается после его возвращения. Для DVS красная индикация
появляется при потере Worker; после исчерпания пяти попыток DVS
восстанавливается через `Refresh Devices` или очередное 60-second
fallback scan. Пользователь подтвердил, что ошибки снимаются после
успешной инициализации. Global Output и другие работающие устройства не
должны переинициализироваться ради восстановления отдельного endpoint;
автоматического Resume Cue нет.

Последняя Windows-проверка после UI Alignment Fix2:
`cargo fmt --all -- --check` --- PASS; `cargo test --locked` --- 370
passed, 0 failed, 2 ignored; `cargo check` и `cargo build` --- PASS.
В выводе компилятора остаётся отдельное future-incompatible warning в
`src/ui/inspector.rs:148` (`1.0` -> `1.0_f32`).

Cue creation toolbar пользователь визуально принял: блок кнопок теперь
расположен по вертикальному центру относительно Notes for selected
event. Default Stereo Pair всё ещё не выровнен: кнопка `Use TaSQ Output
1/2` переносит текст на две строки, а элементы строки визуально
располагаются не на одной горизонтали. Подготовлен UI-only PATCH:
вся строка строится как единый горизонтальный ряд, получает явные
отступы по 3 logical px сверху и снизу, а ширина кнопки увеличена до
210 logical px, чтобы текст оставался в одну строку. Windows visual
verification этого исправления ещё ожидается. Положение Settings по Y
пользователь согласился оставить без дальнейших изменений.

TaSQ 0.9.1 планируется как **Preview Release**, а не как универсально
подтверждённая production-stable версия.

Известные ограничения и незавершённые функции перечислены отдельно:

-   [KNOWN_ISSUES.md](KNOWN_ISSUES.md) --- известные проблемы и
    ограничения.
-   [FEATURES.md](FEATURES.md) --- что уже работает и что находится в
    разработке.
-   [CHANGELOG.md](CHANGELOG.md) --- история изменений по версиям.

Ранее на Legacy Rodio при высокой многоканальной нагрузке через Dante
Virtual Soundcard наблюдался callback overload и замедление
воспроизведения. Stage 4.3b2 подключил Sparse Renderer к общему ASIO
endpoint mixer. После Windows-сборки и 348 успешных автоматических
тестов пользователь проверил Legacy и Sparse через DVS ASIO при 1, 4, 5,
6 и 7 одновременно звучащих Cue: замедления не наблюдалось,
синхронизация сохранилась. В логах Sparse зафиксировано до 24 активных
Cue; в одном измеренном окне callback average составил 841.45 µs,
maximum --- 2573 µs, over-budget --- 0. Legacy остаётся режимом по
умолчанию; Sparse включается для ASIO через `TASQ_SPARSE_RUNTIME=1`.
Финальная аппаратная регрессия на физической Dante системе остаётся в
Stage 4.3b5; эти результаты не являются гарантией для любой конфигурации
оборудования.

Stage 4.3b3 Atomic PlayBatch принят; ранее подтверждённые проверки
атомарного запуска и поколений воспроизведения остаются закрытыми.
Stage 4.3b4 продолжает включать завершение lifecycle/recovery acceptance;
ASIO Recovery One-Shot Probe прошёл пользовательскую проверку на DVS и
TASCAM. Stage 4.3b5 включает явное переключение Legacy/Sparse и
финальную аппаратную регрессию. Stage 4.2b1, 4.2b2 и 4.2b3 ранее прошли
пользовательские Windows-проверки. Stage 4.2b4 --- test-only Lifecycle &
Stress Testing --- также принят после Windows-проверки: Renderer ---
9/9; Ownership --- 15/15; Reaper --- 7/7; Runtime Pump --- 13/13;
Runtime Contract --- 19/19; Sparse Mixer --- 11 passed, 1 intentionally
ignored. Полная suite: 340 discovered, 338 passed, 0 failed, 2
intentionally ignored. `cargo fmt`, `cargo fmt --check`, `cargo check`
и `cargo build` завершились успешно. Эти этапы остаются вне обычного
воспроизведения.

Stage 4.3a --- test-only Sparse Cue Control Bridge --- принят после
пользовательской Windows-проверки Fix1: Reaper acknowledgement test
прошёл 20/20 последовательных запусков; Ownership --- 15/15; полная
suite --- 342 passed, 0 failed, 2 intentionally ignored. `cargo check` и
`cargo build` завершились успешно. Этап проверяет control contract для
будущего Sparse Renderer, но остаётся test-only: production Audio Engine
и обычное воспроизведение не менялись.

### Future Roadmap

Planned work includes native cross-platform DSP effects (Reverb, Delay,
Compressor, Gate, and Limiter); Cue and Master Bus Insert / Send /
Return routing; Reverb/Delay tails that continue after a source Cue
reaches natural EOF; and a controller-independent MIDI Map Mode for
faders, knobs, buttons, commands, and effect parameters. The design is
not tied to a specific controller brand. Gated Reverb and MIDI panning
are outside the current scope. These features are not available in
Preview 0.9.1.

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
