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
-   Собственные DSP-эффекты (Reverb, Delay, Compressor, Parametric
    Equalizer, Gate, Limiter), FX Insert / Send / Return и универсальный
    MIDI Map Mode находятся в дорожной карте и пока не реализованы.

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

Последняя пользовательская Windows-проверка после
`TaSQ_Compile_Warnings_Cleanup.patch`: `git apply --check` и применение,
`cargo fmt --all`, `cargo fmt --all -- --check`, полный `cargo test`
(379 passed, 0 failed, 2 ignored), `cargo check --locked --all-targets`,
`cargo clippy --locked --all-targets` и `cargo build` --- PASS.
В приложенном логе Clippy и Cargo warnings не выведены. Два ignored-теста
остаются намеренными ручными performance benchmarks.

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

Legacy Rodio ранее показывал callback overload при высокой нагрузке
Dante Virtual Soundcard. Sparse Runtime подключён к production ASIO
endpoint mixer; пользователь подтвердил DVS ASIO tests с 1 / 4 / 5 / 6 /
7 Cue и сохранение синхронизации. Предыдущие измерения включали до 24
активных Sparse Cue. Это не гарантия для любого Dante / ASIO оборудования.

Stage 4.3b5 Playback Engine Selector реализован. Пользовательская
Windows-проверка после Compile Fix2 и Warning Cleanup прошла:
379 passed, 0 failed, 2 ignored; fmt / check / clippy / build --- PASS.
В `logs(2).zip` зафиксирован запуск Sparse на DVS ASIO (128 каналов) и
TASCAM US-366 ASIO (6 каналов). Попытка запуска Sparse через DirectSound
была намеренным тестом; отказ с сообщением о необходимости ASIO является
ожидаемым. Sparse на текущей Windows-версии поддерживает только ASIO,
Legacy остаётся доступным для текущих Windows backends, скрытого
переключения Sparse → Legacy нет.

Отдельная физическая Dante receiver регрессия не подтверждена DVS
software endpoint логами. Не заявлять универсальную производительность
на любых конфигурациях; аппаратные тесты Legacy ограничивать известной
границей до 4 Cue, нагрузку выше 4 проверять на Sparse.

Stage 4.3b3 Atomic PlayBatch принят. Stage 4.3b4 Lifecycle Fix1 / Fix2
функционально принят после Windows validation: 376 passed, 0 failed,
2 ignored; Reaper / Sparse Bridge / Worker Supervisor focused tests ---
4/4, 7/7 и 4/4; `cargo check` и `cargo build` --- PASS. Более поздний
общий Warning Cleanup прогон на актуальной рабочей копии завершился
без Clippy warnings. ASIO Recovery One-Shot Probe прошёл пользовательскую
проверку на DVS и TASCAM. Stage 4.3b5 selector прошёл Windows validation;
отдельно остаётся физическая Dante receiver регрессия. Stage 4.2b1,
4.2b2 и 4.2b3 ранее прошли пользовательские Windows-проверки.
Stage 4.2b4 --- test-only Lifecycle & Stress Testing --- также принят
после Windows-проверки: Renderer --- 9/9; Ownership --- 15/15; Reaper
--- 7/7; Runtime Pump --- 13/13; Runtime Contract --- 19/19; Sparse
Mixer --- 11 passed, 1 intentionally ignored. Эти этапы остаются
архитектурными / regression этапами и не добавляют отдельные пользовательские
controls.

Stage 4.3a --- test-only Sparse Cue Control Bridge --- принят после
пользовательской Windows-проверки Fix1: Reaper acknowledgement test
прошёл 20/20 последовательных запусков; Ownership --- 15/15; полная
suite --- 342 passed, 0 failed, 2 intentionally ignored. `cargo check` и
`cargo build` завершились успешно. Этап проверяет control contract для
будущего Sparse Renderer, но остаётся test-only: production Audio Engine
и обычное воспроизведение не менялись.

### Future Roadmap

Planned work includes native cross-platform DSP effects (Reverb, Delay,
Compressor, Parametric Equalizer, Gate, and Limiter); Cue and Master Bus Insert / Send /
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
