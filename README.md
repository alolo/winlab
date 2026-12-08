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
-   Выбор Playback Engine: Legacy (Rodio) или Sparse Runtime; выбор
    хранится в настройках приложения и отдельно в каждом проекте.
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

Последняя Windows-проверка на Rust 1.100.1 после Stage 4.3b4
Lifecycle Fix2: `git apply --ignore-space-change --check`,
`git diff --check`, `cargo fmt --all` и `cargo fmt --all -- --check`
--- PASS; `endpoint_source_drop` --- 4/4, `sparse_runtime_bridge`
--- 7/7, `worker_shutdown_safety` --- 4/4; полный `cargo test` ---
376 passed, 0 failed, 2 ignored; `cargo check` и `cargo build` ---
PASS. Два ignored-теста являются ручными performance benchmarks.
`cargo clippy --locked --all-targets` после Fix2 не запускался;
предыдущий прогон после Fix1 завершился с 61 предупреждением.
Массовая очистка предупреждений не входит в текущий Stage.

Пользователь подтвердил нормальную работу TASCAM US-366 в Legacy и
Sparse, Dante в Sparse, а также закрытие TaSQ во время активного
воспроизведения. DVS Recovery проверялось отдельно до Lifecycle Fix1.
Lifecycle Fix2 добавил и подтвердил Windows regression tests для
Reaper queue saturation/disconnect и Windows Job Object Supervisor:
`supervisor_terminates_registered_worker_job` и
`closing_worker_job_terminates_remaining_child_processes` прошли.
Это автоматическое подтверждение поведения Supervisor на тестовых
дочерних процессах; штатное закрытие GUI во время playback остаётся
отдельным подтверждённым ручным сценарием.

Cue creation toolbar пользователь визуально принял: блок кнопок теперь
расположен по вертикальному центру относительно Notes for selected
event. Выравнивание Default Stereo Pair остаётся минорной UI-задачей и
отложено до завершения критических Stage. Положение Settings по Y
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
maximum --- 2573 µs, over-budget --- 0. Legacy остаётся режимом по умолчанию. Sparse выбирается оператором
в Settings → Audio и на Windows доступен только с ASIO. Выбор проекта
имеет приоритет только для открытого проекта и не меняет глобальный
default. В Settings → Audio есть отдельные selectors для глобального
default и движка текущего проекта; новые проекты и старые проекты без
поля engine наследуют глобальное значение. При
ошибке Sparse TaSQ блокирует новые запуски и предлагает Retry, открыть
Audio Settings или явно переключиться на Legacy. Автоматического
переключения движка нет. Windows-проверка нового selector PATCH ещё
ожидается.

Финальная аппаратная Dante-регрессия остаётся в Stage 4.3b5: Legacy
проверяется максимум до четырёх Cue (четыре — пограничный сценарий),
а нагрузка выше четырёх Cue проверяется только на Sparse. Это не
гарантия для любой конфигурации оборудования.

Stage 4.3b3 Atomic PlayBatch принят; ранее подтверждённые проверки
атомарного запуска и поколений воспроизведения остаются закрытыми.
Stage 4.3b4 Lifecycle Fix1 / Fix2 функционально принят после Windows
validation: 376 passed, 0 failed, 2 ignored; Reaper / Sparse Bridge /
Worker Supervisor focused tests --- 4/4, 7/7 и 4/4; `cargo check` и
`cargo build` --- PASS. Fix2 изменил только regression tests и не
затрагивает production playback path. `cargo clippy --locked --all-targets`
после Fix2 завершился успешно с предупреждениями: 61 для основной
сборки и 85 для test build (включая повторяющиеся предупреждения и
неиспользуемые зависимости). ASIO Recovery One-Shot Probe прошёл
пользовательскую проверку на DVS и TASCAM. Stage 4.3b5 включает явное
переключение Legacy/Sparse и финальную аппаратную регрессию. Stage 4.2b1, 4.2b2 и 4.2b3 ранее прошли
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
