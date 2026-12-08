# TaSQ --- история изменений / Changelog

**Язык / Language:** Русский ниже · English follows

## Русская версия

### Актуализация 09.12.2026

- Stage 4.3b5 Playback Engine Selector прошёл Windows compile / test / build validation после Compile Fix2 и Warning Cleanup. Sparse Runtime на ASIO DVS и TASCAM подтверждён приложенными логами; отказ Sparse на DirectSound был намеренным capability test.
- Warning Cleanup принят: 379 passed, 0 failed, 2 ignored; fmt / check / clippy / build — PASS.
- Старый проект, созданный в TaSQ 0.9.0, открыт в актуальной ревизии; совместимость этого проекта подтверждена пользователем.
- Пользователь завершил ручной acceptance test Stage 4.3b5 project-scoped engine persistence: проект A сохранён с Legacy, проект B — с Sparse; после закрытия и повторного запуска TaSQ оба проекта открылись со своими движками, глобальный app default не перезаписался. Endpoint recovery и физический Dante receiver остаются отдельными проверками.
- Следующий активный функциональный этап — Stage 19 Live Cue Editing: Fade / Waveform curve, Playing Seek, Loop и Start / End.
- В Stage 5 Native DSP Effects & Routing добавлен Parametric Equalizer к ранее запланированным Reverb, Delay, Compressor, Gate и Limiter. Эффекты и FX graph пока не реализованы.


### Stage 4.3b5 Playback Engine Selector — Windows validation completed

### Compile Warning Cleanup — Windows validation completed

- Подготовлены локальные исправления предупреждений Rust/Clippy: лишний `mut`, `dead_code` для сохранённого compatibility-конструктора, упрощение безопасных выражений и циклов, корректировка iterator-based обхода channel routes, а также точечные обоснованные `allow` для структурных API/enum и ownership-preserving `Result`.
- Удалены пять прямых зависимостей, не используемых исходниками: `egui_extras`, `midly`, `notify`, `symphonia` (Rodio уже включает Symphonia через feature `symphonia-all`) и `tokio`. Транзитивные зависимости, необходимые другим crate, остаются в `Cargo.lock`.
- Изменения не затрагивают MIDI/OSC поведение, аудиопротокол, runtime lifecycle или DSP. Пользовательский Windows-прогон завершился успешно: fmt / fmt-check, `cargo test` (379 passed, 0 failed, 2 ignored), `cargo check --locked --all-targets`, `cargo clippy --locked --all-targets` и `cargo build` — PASS; в приложенном логе Clippy warnings не выведены.


-   Добавлен явный `PlaybackEngine`: `Legacy (Rodio)` и `Sparse Runtime`.
    Legacy остаётся default.
-   Глобальная настройка приложения хранит engine preference для новых
    проектов и старых проектов без project-scoped поля. Каждый проект
    сохраняет собственный `settings.playback_engine`; при открытии
    project selection имеет приоритет для открытого проекта, не перезаписывая глобальное app preference. В Settings → Audio есть отдельные controls для app default и engine текущего проекта; изменение project engine не перезаписывает app default.
    Проекты старых версий без поля наследуют app preference при открытии.
-   Версия project schema повышена до 5. Worker IPC protocol повышен до 6;
    выбранный engine передаётся в global и per-Cue Workers и сохраняется
    при recovery / restart.
-   Sparse Runtime на текущей Windows-сборке разрешён только для ASIO.
    Для будущей macOS-сборки отдельный platform-native backend (например,
    CoreAudio) должен быть добавлен явно; ASIO не используется как
    переносимая абстракция.
-   Удалён выбор Sparse через `TASQ_SPARSE_RUNTIME`. Engine задаётся
    настройкой, а не переменной окружения.
-   Убраны скрытые переходы Sparse → Legacy при инициализации endpoint,
    подготовке Cue и Seek. Если Sparse не может инициализироваться или
    подготовить Cue, TaSQ сообщает об ошибке, блокирует новые старты и
    показывает окно с действиями Retry, Audio Settings и Switch to Legacy.
-   Переключение движка разрешено только когда все Cue остановлены.
    Переключение не меняет Global Output, Default Stereo Pair или
    project routing. Если выбранный engine несовместим с backend или не
    запускается, playback остаётся заблокированным до явного решения
    оператора.
-   Добавлены тесты project engine serialization / migration и проверки
    backend capability policy. PATCH SHA-256: `ec33af89d1eabbe2f37aa07322b8ecb5ef41ca5637afc9a4aaa6bb3234879f46`.
    База: `tasq4.3b4test.zip`, SHA-256
    `20426dfc25567a0e515c01ba1e23813a9960ce9e12802b3a478732906718ab33`,
    Git HEAD `8208cc8` с Lifecycle Fix2. `git apply --check`, применение
    и `git diff --check` прошли на точной базе; Windows compile/tests
    ещё не запускались.
-   Изменены `src/config/mod.rs`, `src/project/save_load.rs`,
    `src/audio/engine.rs`, `src/audio/worker.rs`, `src/app.rs`.
    MIDI, OSC, Atomic PlayBatch, crossfade и Sparse render algorithm не
    перепроектировались.
-   Первый Windows compile attempt выявил неполную передачу
    `PlaybackEngine` в `ensure_device_output()` и отсутствующее поле
    `playback_engine` в тестовом `WorkerEngineMetadata` initializer.
    Compile Fix1 добавил параметр в `ensure_device_output()`, передачу
    его в `open_device_output()` и `PlaybackEngine::Legacy` в тестовый
    metadata fixture. Однако следующая Windows-компиляция выявила ещё
    три E0425: значение не доходило до `handle_play_batch()` и
    `handle_command()`. Поэтому Compile Fix1 был неполным.
-   Compile Fix2 добавляет `playback_engine` в сигнатуры
    `handle_play_batch()` и `handle_command()` и передаёт его из
    `audio_worker_loop()` в обе ветви обработки команд, а также из
    PlayBatch в вложенный вызов `handle_command()`. Изменён только
    `src/audio/engine.rs`; логика воспроизведения не меняется, это
    исправление передачи уже выбранного engine по call chain.
    PATCH: `TaSQ_Stage4_3b5_Compile_Fix2_CallChain.patch`; SHA-256:
    `3041ab0f67832185a276f2e48b4868fdb48e56854b1bd4ff72a81b8a3767bf66`.
    База: `tasq4.3b5fix1.zip`, SHA-256:
    `ad76f1b2e5d0bf3d0430d3a00397b7f80dcbd8629345b7aba74e8677a2488ed9`,
    Git HEAD `16d0a40` (`main`). `git apply --ignore-space-change
    --check` прошёл на точной базе. Windows formatting, compilation,
    tests и runtime validation после Compile Fix2 ожидаются.
-   Dante test scope: Legacy --- до 4 Cue включительно (4 является
    пограничным сценарием); больше 4 Cue повторно на Legacy не проверяем.
    Sparse --- 1 / 4 / 5 / 6 / 7 Cue и при необходимости более высокая
    нагрузка. Причина: Legacy slowdown выше 4 Cue уже известен, а Sparse
    и разрабатывается для устранения этого ограничения.

### Unreleased --- Stage 4.3b4 Sparse Runtime / Worker Supervisor Lifecycle Verification

-   Lifecycle Fix1 в `SparseRuntimeEndpointSource::drop()` передаёт
    активные ownership slots и ещё не обработанные `Add` payload в
    Reaper. Handoff повторяется вне render callback с deadline 500 ms;
    при disconnect или превышении deadline остаётся диагностическое
    предупреждение.
-   Добавлены regression tests для active payload и queued Add payload;
    пользовательская Windows-проверка этих тестов прошла.
-   Windows validation на Rust 1.100.1: `cargo fmt --all -- --check`
    --- PASS; `endpoint_source_drop` --- 2/2 PASS;
    `sparse_runtime_bridge` --- 5/5 PASS;
    `sparse_runtime_ownership` --- 18/18 PASS;
    полный `cargo test` --- 372 passed, 0 failed, 2 ignored;
    `cargo check --locked --all-targets` и `cargo build` --- PASS.
    `cargo clippy --locked --all-targets` завершился с 61 warning;
    предупреждения не блокировали сборку.
-   Пользователь подтвердил ручную регрессию: TASCAM US-366 в Legacy
    и Sparse; Dante в Sparse; закрытие TaSQ во время активного
    воспроизведения. DVS Recovery проверялось отдельно до Lifecycle Fix1.
    Это подтверждает штатный shutdown, но не принудительное завершение
    зависшего Worker через Supervisor.
-   Lifecycle Fix2 добавил regression tests для Reaper Queue saturation
    во время endpoint teardown, Reaper disconnect и Windows Job Object
    Supervisor: принудительное завершение зарегистрированного процесса
    и `KILL_ON_JOB_CLOSE`. Изменены только тестовые части
    `src/audio/sparse_runtime_bridge.rs` и `src/audio/worker.rs`;
    production playback path не менялся.
-   При saturation Reaper очередь принимает bounded batch; оставшиеся
    unattached payload удерживаются до deadline и после quiescence
    уничтожаются на endpoint teardown thread. При Reaper disconnect
    payload не считается переданным; отказ диагностируется, остаток
    освобождается после quiescence.
-   Windows validation на Rust 1.100.1 после Fix2: применение PATCH,
    `git diff --check`, `cargo fmt --all` и `cargo fmt --all -- --check`
    --- PASS; `endpoint_source_drop` --- 4/4; `sparse_runtime_bridge`
    --- 7/7; `worker_shutdown_safety` --- 4/4; полный `cargo test` ---
    376 passed, 0 failed, 2 ignored; `cargo check` и `cargo build` ---
    PASS. `cargo clippy --locked --all-targets` после Fix2 не запускался;
    предыдущий прогон после Fix1 завершился с 61 warning.
-   Windows tests подтвердили принудительное завершение зарегистрированного
    дочернего процесса через `AudioWorkerJobSupervisor::terminate_all()`
    и завершение оставшихся дочерних процессов при закрытии Job Object
    (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`). Это проверка Supervisor на
    тестовых процессах, не отдельный тест падения production Worker.
-   PATCH: `TaSQ_Stage4_3b4_Lifecycle_Fix2_Supervisor_Regression.patch`.
    SHA-256:
    `a331c5d4efb450b061af3a5bf9bb2c0593826e5c080475983cc1b8bab573504d`.
    База: `tasq4.3b4Compete.zip`, Git HEAD `8208cc8`.
-   Stage 4.3b4 функционально принят после успешных Windows tests.
    Повторная ручная аппаратная проверка не требуется: Fix2 содержит
    только regression tests и не меняет production playback path.

### Unreleased --- Default Stereo Pair Row Fix3 (Windows visual verification pending)

-   Пользователь подтвердил, что Cue creation toolbar после UI Alignment
    Fix2 визуально выровнен правильно; этот элемент считается принятым.
-   Default Stereo Pair после предыдущего Fix2 остался визуально
    неровным: кнопка `Use TaSQ Output 1/2` переносит подпись на две
    строки, из-за чего высота строки и вертикальное положение остальных
    элементов выглядят неодинаково.
-   Подготовлен минимальный UI-only fix: строка заменена на обычный
    `ui.horizontal` с вертикальным `Align::Center`; сверху и снизу
    добавлено по 3 logical px через `ui.add_space(3.0)`. Высота всех
    controls остаётся 28 logical px; ширина кнопки `Use TaSQ Output 1/2`
    увеличена с 174 до 210 logical px, чтобы текст не переносился.
-   Не меняются значения Default Stereo Pair, обработчики выбора,
    сохранение project routing, логическая маршрутизация или аудиодвижок.
    Settings window Y-position также не меняется.
-   PATCH: `TaSQ_Default_Stereo_Pair_Row_Fix3.patch`. Изменён только
    `src/app.rs`. База: `tasq4.3b3Complete.zip`, Git HEAD `fa3b4eb`
    (`main`); patch рассчитан на точную рабочую копию из архива,
    включая уже присутствующие незакоммиченные изменения. Windows
    compilation и визуальная проверка ещё ожидаются.

### Unreleased --- ASIO Recovery Probe + UI Alignment Fix1 (Windows validation completed; Default Stereo Pair follow-up pending)

-   Пользователь подтвердил, что после пяти неудачных попыток DVS
    восстанавливается при `Refresh Devices` и при очередном 60-second
    fallback scan; красная рамка ошибки снимается после успешного
    восстановления. TASCAM US-366 продолжает корректно показывать
    disconnect / reconnect.
-   Windows validation после применения PATCH: `cargo fmt --all -- --check`
    --- PASS; `cargo test --locked` --- 370 passed, 0 failed, 2 ignored;
    `cargo check` и `cargo build` --- PASS. Future-incompatible warning
    `src/ui/inspector.rs:148` (`1.0` -> `1.0_f32`) остаётся.
-   Cue creation toolbar пользователь визуально принял как корректно
    центрированный относительно Notes for selected event. Default
    Stereo Pair не принят; отдельный Fix3 описан выше.

### Unreleased --- Audio Runtime Health Indicator + Settings UI Fix1 (Windows verification pending)

-   По новым DVS логам подтверждено отличие от TASCAM: TASCAM исчезает
    из Windows WASAPI/DirectSound inventory и его ASIO endpoint получает
    correlated offline state. Для DVS в этих логах не обнаружено
    связанного Windows endpoint removal; запись ASIO в TaSQ Device
    Registry поэтому может оставаться `Available`, хотя Worker при
    повторном открытии сообщает `endpoint ... no longer available` /
    `AudioSM::init nChannels is 0`, а native output callback перестаёт
    продвигаться. Это не доказывает, что Windows считает DVS рабочим.
-   Добавлен runtime endpoint issue overlay в Cue List. `EndpointLost` и
    `EndpointRecoveryFailed` помечают endpoint по паре backend + stable
    ID; все Audio Cues, маршрутизированные на этот endpoint, получают
    красную рамку даже если ASIO endpoint остаётся в Device Registry как
    Available. Ошибка снимается после `EndpointRecovered` или успешного
    ручного переключения на этот endpoint.
-   Runtime overlay используется для визуального output issue и не
    меняет Device Registry inventory, recovery retry schedule, создание
    Worker, GO/preflight или автоматическое возобновление
    воспроизведения.
-   Этот PATCH не решает отдельный вопрос автоматического обнаружения
    возвращения DVS после исчерпания пяти попыток: в приложенных логах
    нет связанного Windows Core Audio arrival event, а 60-секундный
    fallback пока не сканирует ASIO. После исчерпания попыток
    пользовательский GO запускает новый recovery cycle; в одной сессии
    Worker восстановился примерно за 991 ms после GO. Для физического
    TASCAM Windows event запускает recovery до следующего GO. Безопасный
    ASIO probe --- отдельная задача, нельзя включать ASIO host
    enumeration во время другого активного ASIO Worker без проверки
    конфликтов драйвера.
-   Settings window центрируется при каждом новом открытии; после
    открытия оператор может перемещать окно вручную. Строка Default
    stereo pair выровнена по единой высоте 28 logical px с вертикальным
    центрированием label, кнопки, L/R и ComboBox.
-   Добавлены два unit tests на runtime endpoint issue key: backend и
    stable endpoint ID не должны пересекаться.
-   Изменён только `src/app.rs`. PATCH подготовлен на базе актуального
    `tasq4.3b3+git.zip`; Windows compilation, tests и визуальная /
    аппаратная проверка ещё не выполнялись.
-   В приложенных логах `affected_cues=0` возникало после `Stop All`,
    когда активных Cue owners уже не было. Runtime red outline теперь
    отделён от active Cue ownership и должен отображаться также на
    остановленных Cue, использующих проблемный endpoint.

### Unreleased --- Audio Recovery Event-Driven Monitor Fix1 (focused Windows tests passed; hardware regression pending)

-   Удалён двухсекундный reconnect polling после потери ранее известного
    Windows-аудиоустройства.
-   Сохранены уведомления Windows Core Audio через
    `IMMNotificationClient`; событийный запрос запускает немедленное
    сканирование, а резервный интервал остаётся 60 секунд.
-   После событийного сканирования резервный deadline отсчитывается
    заново; повторные callback-события в уже заполненную очередь не
    создают дублирующих INFO-записей.
-   Подробности фонового hot-plug сканирования переведены на `DEBUG`;
    сообщения о реальных изменениях устройств и ошибках сохранены.
-   Пользователь применил PATCH к Windows working copy.
    `cargo test device_registry::tests -- --nocapture`: 14 passed, 0
    failed, 355 filtered out.
-   Полная suite, `cargo fmt --check`, `cargo check`, `cargo build` и
    физический hot-plug regression ещё не подтверждены. Компиляция
    тестовой цели выдала отдельное future-incompatible warning в
    `src/ui/inspector.rs:148` (`1.0` → `1.0_f32`); этот файл не входит в
    scope патча.

### Unreleased --- Stage 4.3b3 Fix2 + UI Polish Fix1 (Windows verification pending)

-   Auto-Continue preflight now checks the complete automatic segment
    before dispatch. Known offline routes, missing files, routing
    errors, downstream runtime Audio / Play / Fade errors, Group
    audio-child errors, and runtime errors on Play / Fade audio targets
    block the new segment.
-   Sparse GO-again replacement now preserves incoming and newer
    generations; only the latest previous generation receives the
    existing 20 ms crossfade, while older restart tails are retired.
-   Added eight focused tests for Auto-Continue segment collection,
    runtime error classification, and Sparse generation replacement.
-   UI: Notes and Settings move to the upper-right project row; the Cue
    creation toolbar receives symmetric 6 px vertical spacing.
-   Inspector Notes starts at 490×70 logical px, supports manual
    bottom-right drag resizing, scrolls long text internally, and
    independently clamps its displayed size to the available Inspector
    bounds. Per-Cue preferred size is retained for the current
    application session.
-   Audio PATCH changes only `src/app.rs` and `src/audio/engine.rs`; UI
    PATCH changes only `src/app.rs` and `src/ui/inspector.rs`.
-   Both code-only PATCH files apply sequentially to
    `tasq4.3b3fix1.zip`. Windows compilation, tests and manual
    regression remain pending.

### Stage 4.3b3 Fix1 Rebased --- Windows validation completed

-   Пользователь подтвердил форматирование и все focused tests: Atomic
    PlayBatch 4/4; UI colors / SVG 2/2; Inspector size 3/3.
-   Полная suite: 354 passed, 0 failed, 2 ignored; `cargo check` и
    `cargo build` --- PASS.

В этом файле публикуются пользовательские изменения между версиями TaSQ.

### Stage 4.3b3 Fix1 Rebased --- Windows validation completed

-   Предыдущий Fix1 не применился к фактической копии после `cargo fmt`
    из-за несовпадения контекста; он заменён rebased PATCH на точной
    базе `tasq4.3b3.zip` (SHA-256
    `c2111bb7bfce789b31c53604705cff94097c79a5355efccc45aac71aad8349d4`).
-   Render-side Add handler сопоставляет успешный `Result<SlotToken, _>`
    как `Ok(_)`.
-   Три теста `try_add_payload()` используют
    `assert!(...is_ok(), message)` вместо `.expect()`, чтобы не
    требовать `Debug` от move-only payload.
-   Литерал толщины SVG/button border типизирован как `1.0_f32`.
-   Изменены только `src/audio/sparse_runtime_bridge.rs` и `src/app.rs`.
-   `git apply --check`, `git apply` и `git diff --check` прошли на
    точной базе. Пользователь подтвердил форматирование, focused tests,
    полную suite (354 passed, 0 failed, 2 ignored), `cargo check` и
    `cargo build` --- PASS.

### Stage 4.3b3 Atomic PlayBatch --- Windows compile/tests passed; manual atomicity regression pending

-   PlayBatch теперь готовит все Cue во временном наборе и не меняет
    предыдущие поколения, пока подготовка не завершена целиком.
-   Sparse Add-команды получают batch tracker; render thread
    обрабатывает их FIFO и публикует общий start-frame gate только после
    успешной установки всех Sparse payload.
-   Если подготовка Cue не удалась или render-side Ownership отклонил
    Add, общий gate отменяется; новые Cue не начинают частичное
    воспроизведение, предыдущие поколения остаются активными.
-   Замена предыдущих поколений и существующий 20 ms GO-again crossfade
    выполняются только после подтверждения успешной установки batch.
-   Atomic guarantee действует внутри одного output endpoint / Worker.
    Независимые физические endpoint имеют отдельные sample clocks и не
    получают межустройственную фазовую синхронизацию.
-   Добавлены focused tests на render-side batch arm, отказ установки и
    отменённый sample gate. После Rebased Fix1 все четыре audio focused
    tests, полная suite (354 passed, 0 failed, 2 ignored), `cargo check`
    и `cargo build` прошли на Windows. Ручная проверка all-or-nothing с
    намеренно сломанной Cue и GO-again replacement остаётся открытой до
    Fix2.

### UI Polish v53 --- focused Windows tests passed; visual acceptance pending

-   Cues menu emoji заменены встроенными SVG.
-   Toolbar Cue-creation buttons объединены общей статичной
    поверхностью; Notes и Settings остаются отдельными кнопками. Размер
    hit target --- 28×28, on-screen SVG --- 20×20; hover +10% и press
    −5% масштабируют только SVG.
-   Для Dark / Black кнопки используют `#ffffe3`; Light использует фон
    `#fcfced` и кнопки `#6c6d6d`.
-   Continue control центрирован по вертикали; popup ограничен шириной
    окна, текст переносится и selected label обрезается по bounds с
    tooltip.
-   Inspector Notes editor в v53 был увеличен в 1.6 раза. Follow-up Fix1
    заменяет это на фиксированный target 490×70 px с независимым clamp и
    внутренней прокруткой длинного текста.

### Unreleased --- Stage 4.3b2 Fix1: compile corrections (Windows validation completed)

-   Исправлена передача `streams` в `request_sparse_player_retirement` в
    `audio_worker_loop`: добавлено требуемое изменяемое заимствование.
-   В тесте Production Runtime Bridge аргументы `SamplesBuffer::new`
    приведены к API Rodio 0.23 через `NonZeroU16` и `NonZeroU32`.
-   Удалён неиспользуемый импорт `rodio::Source`.
-   Изменены только `src/audio/engine.rs` и
    `src/audio/sparse_runtime_bridge.rs`; production audio behavior
    намеренно не перепроектировался.
-   `git apply --check`, `git apply` и `git diff --check` прошли на
    точной загруженной базе. После Fix1 пользователь подтвердил
    `cargo fmt`, `cargo test` --- 348 passed, 0 failed, 2 ignored;
    `cargo check` и `cargo build` --- PASS.

### Unreleased --- Stage 4.3b2 Production Runtime Bridge (Windows validation completed)

-   Добавлен production bounded Command Pump для Sparse endpoint.
-   Реальные подготовленные Cue payload передаются из Audio Worker в
    render-side fixed-slot Ownership; в callback не создаются и не
    уничтожаются крупные source resources.
-   Sparse Renderer подключается один раз к общему Rodio endpoint Mixer
    и формирует один endpoint frame, маршрутизируя исходные каналы Cue
    напрямую в назначенные выходы.
-   Сохранён общий Decoder / Loop / Speed-Pitch / PCM Prefetch / Volume
    Automation pipeline. Добавлены Sparse control handles для Pause /
    Resume / Stop / Volume; live routing и output gains обновляются
    через неблокирующие snapshots.
-   Reaper ACK forwarding подключён к Worker control loop. В
    `MIXER_OUTPUT_PROFILE` добавлен счётчик `sparse_active_cues`.
-   Sparse включается только для ASIO и только при
    `TASQ_SPARSE_RUNTIME=1`. Без переменной инициализируется прежний
    Legacy Rodio path. При ошибке инициализации или переполнении Add
    queue сохраняется fallback на Legacy.
-   Пользовательская Windows-проверка: `cargo test` --- 348 passed, 0
    failed, 2 ignored; `cargo check` и `cargo build` --- PASS.
-   Ручная Legacy/Sparse проверка через DVS ASIO на 1 / 4 / 5 / 6 / 7
    одновременно звучащих Cue прошла без наблюдаемого замедления;
    синхронизация сохранилась. Sparse telemetry зафиксировала до 24
    активных Cue; в одном окне callback average --- 841.45 µs, maximum
    --- 2573 µs, over-budget --- 0.
-   Stage 4.3b2 принят по Windows и DVS ASIO проверкам. Финальная
    аппаратная регрессия на физической Dante системе остаётся в 4.3b5.
-   Atomic PlayBatch --- Stage 4.3b3; Reaper/recovery --- Stage 4.3b4;
    Legacy/Sparse switching и hardware comparison --- Stage 4.3b5.

### Unreleased --- внутренняя разработка Stage 4.3b2b (не часть релиза 0.9.1)

-   Stage 4.3a Sparse Cue Control Bridge принят после пользовательской
    Windows-проверки Fix1, но остаётся test-only; production Audio
    Engine не менялся. Проблемный Reaper acknowledgement test прошёл
    20/20 последовательных запусков; Ownership --- 15/15; полная suite
    --- 342 passed, 0 failed, 2 intentionally ignored. `cargo check` и
    `cargo build` прошли. Fix1 устраняет timing race в синхронизации
    теста; это не исправление DVS и не production integration.
-   Stage 4.3b1 Split Render / Control Ownership & Reaper ACK Bridge
    принят после пользовательской Windows-проверки: Ownership 18/18;
    Reaper 7/7; Runtime Contract 19/19; полная suite --- 345 passed, 0
    failed, 2 intentionally ignored. `cargo fmt`, `cargo check` и
    `cargo build` прошли.
-   Stage 4.3b2a Production Ownership Foundation принят после Windows-
    проверки. Contract, Reaper и split Render / Control Ownership
    переведены в production compilation; compatibility facade остаётся
    test-only. Полная suite --- 345 passed, 0 failed, 2 intentionally
    ignored. Live playback не переключался на Sparse Runtime.
-   Stage 4.3b2b Source Preparation Pipeline прошёл автоматическую
    Windows-проверку: source preparation --- 2/2; Channel Router ---
    44/44; Time/Pitch --- 13/13; полная suite --- 347 passed, 0 failed,
    2 intentionally ignored. `cargo fmt --all -- --check`, `cargo check`
    и `cargo build` прошли; предупреждение `dead_code` для
    `PreparedCueSource.source_channels` остаётся. Ручной тест через
    Dante подтвердил отсутствие слышимых артефактов до четырёх
    одновременно звучащих Cue и треск/искажения при превышении четырёх.
    При пяти instances over-budget составил 856/1665 callback (51.4%),
    при шести --- 1255/1359 (92.3%); период callback --- 2.67 ms,
    максимум обработки --- 4.757 ms. Потерь/восстановлений endpoint не
    зарегистрировано; hardware underrun counter недоступен.
    Предупреждение Symphonia `main_data_begin` на Anna ASTI также
    слышимым дефектом TaSQ не признано: пользователь слышал похожий
    артефакт на другом устройстве, поэтому вероятна проблема исходного
    аудиоматериала, но это не доказано. Диагностический performance
    report не содержит MIDI batches/events и OSC activity; это относится
    только к данной записи логов. Отдельные аппаратные проверки
    пользователя подтвердили MIDI Output → Allen & Heath dLive S5000 +
    DM32 и OSC Output → Resolume Arena. MIDI Input / controller mapping
    через `nanoKONTROL2` в этой performance-сессии не проверялся.
    MIDI/OSC Output работают и не входят в Sparse optimization scope.
    Пользователь дополнительно подтвердил корректную работу Speed/Pitch
    и Volume Automation на Anna ASTI и Sofia Rotaru. Реальный 6-channel
    файл отложен: маршрутизация на нужные физические выходы уже
    проверена и не является текущим блокером. Цель Sparse Runtime ---
    устранить замедление Dante при росте числа одновременных Cue;
    production integration ещё впереди. Legacy Rodio пока остаётся
    production playback path.
-   Stage 4.2b1 Bounded Reaper Handoff прошёл пользовательскую проверку
    на Windows: 7/7 новых тестов; полная suite --- 313 passed и 2
    намеренно ignored.
-   Stage 4.2b2 Move-only Cue Source Ownership принят после
    Windows-проверки: Ownership 12/12; Reaper 7/7; Runtime Pump 12/12;
    Runtime Contract 19/19; Sparse Mixer 11 passed, 1 ignored; полная
    suite --- 325 passed, 0 failed, 2 ignored. `cargo fmt --check`,
    `cargo check` и `cargo build` прошли.
-   Stage 4.2b3 Sparse Endpoint Renderer принят после пользовательской
    Windows-проверки: Renderer 5/5; Runtime Pump 13/13; Ownership 12/12;
    Reaper 7/7; Runtime Contract 19/19; Sparse Mixer 11 passed, 1
    ignored; полная suite --- 331 passed, 0 failed, 2 ignored.
    Синтетические тесты подтвердили sample-level parity и fan-out
    16/32/64/128.
-   Stage 4.2b4 Lifecycle & Stress Testing принят после
    Windows-проверки: Renderer 9/9; Ownership 15/15; Reaper 7/7; Runtime
    Pump 13/13; Runtime Contract 19/19; Sparse Mixer 11 passed, 1
    intentionally ignored; полная suite --- 340 discovered, 338 passed,
    0 failed, 2 intentionally ignored. `cargo fmt`, `cargo fmt --check`,
    `cargo check` и `cargo build` завершились успешно. Этап остаётся
    test-only и не меняет production playback path.
-   В Stage 4.2a command pump добавлен лимит обработки 64 команд на
    endpoint-frame boundary; PlayBatch atomicity остаётся отдельной
    задачей.
-   Зафиксирован будущий Stage 5: собственные DSP-эффекты Reverb, Delay,
    Compressor, Gate и Limiter; Cue/Master Insert, Send и Return;
    сохранение Reverb/Delay tails после естественного EOF; универсальный
    MIDI Map Mode для контроллеров разных производителей. Это планы, а
    не функции Preview 0.9.1. Gated Reverb и MIDI panning не входят в
    scope.
-   Это внутренние этапы разработки: пользовательские функции,
    production playback path и поведение DVS не изменялись. Не считать
    test-only прототипы выпущенными функциями.

### 0.9.1 Preview --- подготовка к выпуску

**Статус:** кандидат на Preview Release; окончательная сборка и
регрессионная проверка ещё должны быть завершены.

#### Документация релиза

-   Подготовлено описание проекта и пользовательских возможностей.
-   Разделены проверенные функции, известные ограничения и функции в
    разработке.
-   Зафиксирована целевая версия пакета `0.9.1`.

#### Уточнение документации по маршрутизации (без изменения программы)

-   Зафиксировано, что 16 выходов --- обязательный сценарий проверки
    будущего Sparse Mixer, а не программный максимум.
-   В проектируемой архитектуре не планируется искусственный предел в 16
    destinations; фактическое число выходов должно определяться
    возможностями endpoint и драйвера/backend.
-   Это уточнение проектного намерения, а не реализованная или
    подтверждённая функция Preview 0.9.1. Проверки выше 16 выходов и
    production-интеграция ещё впереди.

#### Важно о составе версии

Изменение номера версии само по себе не меняет поведение Audio Engine.
Подготовленный version-bump patch предназначен для обновления метаданных
версии и не содержит изменений логики воспроизведения.

Полный список изменений непосредственно в программном коде для 0.9.1
необходимо окончательно сверить с предыдущей опубликованной версией
перед публикацией GitHub Release. До этой сверки не следует приписывать
версии новые функции только на основании того, что они уже присутствуют
в текущей тестовой кодовой базе.

#### Известные ограничения

-   Производительность DVS при высокой многоканальной нагрузке требует
    дальнейшей проверки.
-   Sparse Mixer ещё не подключён к production Audio Engine.
-   Межустройственная синхронизация и ряд функций Playlist находятся в
    разработке.
-   MIDI Time Code (MTC) Output Cue добавлен в план будущих реализаций;
    в версии 0.9.1 он не реализован.
-   Экспорт Text Score / Cue Sheet в PDF/DOCX и редактирование
    пользовательских шаблонов добавлены в план будущих реализаций; в
    версии 0.9.1 они не реализованы.

Подробности: [KNOWN_ISSUES.md](KNOWN_ISSUES.md).

### 0.9.0

История изменений версии 0.9.0 будет дополнена после сверки с её
опубликованным исходным кодом и release notes. Неподтверждённые
изменения здесь намеренно не перечисляются.

------------------------------------------------------------------------

## English Version

### Current status — 09 Dec 2026

- Stage 4.3b5 Playback Engine Selector passed Windows compile / test / build validation after Compile Fix2 and Warning Cleanup. Logs show Sparse Runtime on DVS ASIO and TASCAM ASIO; the Sparse + DirectSound refusal was an intentional capability test.
- Warning Cleanup accepted: 379 passed, 0 failed, 2 ignored; fmt / check / clippy / build — PASS.
- A project created in TaSQ 0.9.0 was opened in the current revision; the user confirmed compatibility of that specific project.
- The next active functional stage is Stage 19 Live Cue Editing: Fade / Waveform curve, Playing Seek, Loop, and Start / End.
- Parametric Equalizer has been added to the Stage 5 Native DSP Effects & Routing roadmap alongside Reverb, Delay, Compressor, Gate, and Limiter. The effects and FX graph are not implemented yet.


### Stage 4.3b5 Playback Engine Selector — Windows validation completed

-   Added an explicit `PlaybackEngine` choice: `Legacy (Rodio)` or
    `Sparse Runtime`; Legacy remains the default.
-   The application preference is stored globally and is used for new
    projects and older projects without a project-scoped engine field.
    Each project stores `settings.playback_engine`; a project's value
    takes precedence when it is opened and updates the global preference.
-   Project schema version is now 5. Worker IPC protocol is now 6. The
    selected engine is passed to global and per-Cue Workers and retained
    during endpoint recovery / restart.
-   Sparse Runtime currently requires ASIO on Windows. A future macOS
    backend (for example CoreAudio) must be added explicitly; ASIO is
    not treated as a cross-platform backend abstraction.
-   Removed the `TASQ_SPARSE_RUNTIME` environment-variable selector.
    Engine choice now comes from persisted application/project settings.
-   Removed hidden Sparse → Legacy transitions during endpoint
    initialization, Cue preparation and Seek. On failure TaSQ reports
    the error, blocks new playback starts and offers Retry, Audio Settings
    or an explicit Switch to Legacy action.
-   Engine switching is allowed only after all Cue are stopped. It does
    not change Global Output, Default Stereo Pair or project routing.
    If the selected engine is incompatible with the backend or fails to
    start, playback remains blocked until the operator makes an explicit
    choice.
-   Added project engine serialization/migration tests and backend
    capability policy tests. PATCH SHA-256:
    `ec33af89d1eabbe2f37aa07322b8ecb5ef41ca5637afc9a4aaa6bb3234879f46`.
    Base: `tasq4.3b4test.zip`, SHA-256
    `20426dfc25567a0e515c01ba1e23813a9960ce9e12802b3a478732906718ab33`,
    Git HEAD `8208cc8` with Lifecycle Fix2. Apply-check / apply /
    diff-check passed against the exact base; Windows compile/tests have
    not yet been run.
-   Changed `src/config/mod.rs`, `src/project/save_load.rs`,
    `src/audio/engine.rs`, `src/audio/worker.rs` and `src/app.rs`.
    MIDI, OSC, Atomic PlayBatch, crossfade and the Sparse render algorithm
    are not being redesigned.
-   Dante validation scope: Legacy is tested only up to 4 Cue (4 is the
    known boundary); do not repeat Legacy tests above 4. Sparse is tested
    at 1 / 4 / 5 / 6 / 7 Cue and higher only if needed. The known Legacy
    slowdown above 4 Cue is the reason Sparse exists.

### Unreleased --- Default Stereo Pair Row Fix3 (Windows visual verification pending)

-   The user confirmed that the Cue creation toolbar is now visually
    centered correctly against Notes for selected event after UI
    Alignment Fix2; this part is accepted.
-   Default Stereo Pair remains visually uneven: the `Use TaSQ Output
    1/2` button wraps its caption onto two lines, increasing its apparent
    height and shifting the rest of the row.
-   Prepared a minimal UI-only correction: replace the fixed-height
    nested allocation with a single `ui.horizontal` row using vertical
    `Align::Center`; add explicit 3-logical-pixel top and bottom spacing
    with `ui.add_space(3.0)`. Controls remain 28 logical pixels high;
    the `Use TaSQ Output 1/2` button width increases from 174 to 210
    logical pixels to keep its caption on one line.
-   No Default Stereo Pair values, selection handlers, project routing
    persistence, logical routing, or audio engine behavior are changed.
    The Settings window Y-position is also left unchanged.
-   PATCH: `TaSQ_Default_Stereo_Pair_Row_Fix3.patch`. Only
    `src/app.rs` changes. Base: `tasq4.3b3Complete.zip`, Git HEAD
    `fa3b4eb` (`main`); the patch targets the exact working copy in the
    archive, including its existing uncommitted changes. Windows
    compilation and visual verification are pending.

### Unreleased --- ASIO Recovery Probe + UI Alignment Fix1 (Windows validation completed; Default Stereo Pair follow-up pending)

-   The user confirmed that DVS recovers after the five failed attempts
    through `Refresh Devices` and the next 60-second fallback scan; the
    red error outline clears after successful recovery. TASCAM US-366
    continues to show disconnect / reconnect correctly.
-   Windows validation after applying the PATCH: `cargo fmt --all -- --check`
    --- PASS; `cargo test --locked` --- 370 passed, 0 failed, 2 ignored;
    `cargo check` and `cargo build` --- PASS. The future-incompatible
    warning at `src/ui/inspector.rs:148` (`1.0` -> `1.0_f32`) remains.
-   The user visually accepted the Cue creation toolbar alignment against
    Notes for selected event. Default Stereo Pair remains open and is
    handled by Fix3 above.

### Unreleased --- Audio Runtime Health Indicator + Settings UI Fix1 (Windows verification pending)

-   The new DVS logs confirm a difference from TASCAM: TASCAM disappears
    from the Windows WASAPI/DirectSound inventory, allowing its related
    ASIO endpoint to be marked offline. No related Windows
    endpoint-removal event appears in the DVS logs, so the ASIO record
    in TaSQ's Device Registry can remain `Available` while Worker
    re-open attempts report `endpoint ... no longer   available` /
    `AudioSM::init nChannels is 0` and the native output callback stops
    making progress. This does not prove that Windows itself considers
    DVS operational.
-   Added a runtime endpoint issue overlay to the Cue List.
    `EndpointLost` and `EndpointRecoveryFailed` mark an endpoint by
    backend + stable ID; all Audio Cues routed to that endpoint receive
    the red output-issue outline even when the ASIO endpoint remains
    `Available` in the Device Registry. The issue is cleared after
    `EndpointRecovered` or a successful manual switch to that endpoint.
-   The runtime overlay affects Cue List output-issue presentation only.
    It does not change Device Registry inventory, retry scheduling,
    Worker creation, GO/preflight behavior, or automatic playback
    resumption.
-   This PATCH does not solve automatic detection of DVS returning after
    the five recovery attempts are exhausted: the supplied logs contain
    no related Windows Core Audio arrival event, and the 60-second
    fallback does not scan ASIO. After exhaustion, an operator GO starts
    a new recovery cycle; in one session the Worker recovered about 991
    ms after GO. For physical TASCAM, the Windows event starts recovery
    before the next GO. A safe ASIO probe is a separate task; ASIO host
    enumeration must not be enabled during another active ASIO Worker
    without checking driver conflicts.
-   The Settings window is centered whenever it is opened; the operator
    can still move it manually afterward. The Default stereo pair row
    now uses a consistent 28-logical-pixel height and vertically centers
    its label, button, L/R labels, and ComboBoxes.
-   Added two unit tests for runtime endpoint issue scoping by backend
    and stable endpoint ID.
-   Only `src/app.rs` is changed. The PATCH is prepared against the
    current `tasq4.3b3+git.zip` source snapshot; Windows compilation,
    tests, visual acceptance, and hardware regression have not yet been
    run.
-   In the supplied logs, `affected_cues=0` followed `Stop All`, when no
    active Cue owners remained. The runtime red outline is now
    independent of active Cue ownership and is intended to remain
    visible on stopped Cues routed to the failed endpoint.

### Unreleased --- Audio Recovery Event-Driven Monitor Fix1 (focused Windows tests passed; hardware regression pending)

-   Removed the two-second reconnect polling loop after a previously
    known Windows audio endpoint disappears.
-   Preserved Windows Core Audio notifications through
    `IMMNotificationClient`; device events request an immediate scan,
    while the 60-second fallback interval remains active.
-   An event-triggered scan restarts the fallback deadline. Duplicate
    callbacks arriving while a refresh request is already queued no
    longer produce repeated INFO log entries.
-   Detailed background hot-plug scan output is now logged at `DEBUG`;
    actual device changes and registry errors remain visible.
-   The user applied the PATCH to the Windows working copy.
    `cargo test device_registry::tests -- --nocapture`: 14 passed, 0
    failed, 355 filtered out.
-   The full test suite, `cargo fmt --check`, `cargo check`,
    `cargo build`, and physical hot-plug regression are not yet
    confirmed. The test target emitted a separate future-incompatible
    warning at `src/ui/inspector.rs:148` (`1.0` should be `1.0_f32`);
    that file is outside this patch's scope.

### Unreleased --- Stage 4.3b3 Fix2 + UI Polish Fix1 (Windows verification pending)

-   Fixed Sparse GO-again replacement: cleanup no longer retires the
    incoming generation; the latest previous generation receives the
    existing 20 ms crossfade and older restart tails are retired.
-   Added Auto-Continue chain preflight before dispatch. A known Audio /
    Play / Fade preflight error, including an unavailable output
    endpoint, prevents the checked automatic chain from starting.
-   Moved Notes / Settings to the top-right project-title row and added
    equal 6 px vertical spacing around the Cue-creation toolbar.
-   Inspector Notes targets 490×70 logical px, clamps width and height
    independently, and scrolls long text internally without
    auto-growing.
-   The audio PATCH changes only `src/app.rs` and `src/audio/engine.rs`;
    the UI PATCH changes only `src/app.rs` and `src/ui/inspector.rs`.
-   Both patches passed sequential `git apply --check` / `git apply` on
    the post-Fix1 `tasq4.3b3.zip` source base. Windows compile/tests are
    pending.

### Stage 4.3b3 Fix1 Rebased --- Windows validation completed

-   The user confirmed formatting and all focused tests: Atomic
    PlayBatch 4/4; UI colors / SVG 2/2; Inspector sizing 3/3.
-   Full suite: 354 passed, 0 failed, 2 ignored; `cargo check` and
    `cargo build` passed.

### Unreleased --- Stage 4.3b3 Atomic PlayBatch (patch prepared; Windows verification pending)

-   PlayBatch stages every Cue in a temporary player set and does not
    modify previous generations until the complete incoming batch is
    prepared.
-   Sparse Add commands carry a batch tracker. The render thread
    processes Adds in FIFO order and publishes the shared start-frame
    gate only after every queued Sparse payload has been installed
    successfully.
-   If Cue preparation fails or render-side Ownership rejects an Add,
    the shared gate is cancelled. No partial batch starts and previous
    generations remain active.
-   Previous-generation replacement and the existing 20 ms GO-again
    crossfade are applied only after render-side batch installation is
    confirmed.
-   The atomic guarantee is endpoint-local. Independent physical
    endpoints use separate sample clocks and are not phase-locked by
    this transaction.
-   Focused tests cover render-side batch arm, rejected installation and
    the cancelled sample gate. Windows compilation and test execution
    are pending.

### Unreleased --- UI Polish v53 (UI-only patch prepared; manual verification pending)

-   Replaced emoji in the Cues menu with embedded SVG icons.
-   Cue-creation toolbar buttons now share one static background
    surface; Notes and Settings remain separate buttons. Hit targets are
    28×28 and on-screen SVG glyphs are 20×20; hover +10% and press −5%
    animate only the glyph.
-   Dark / Black toolbar surfaces use `#ffffe3`; Light uses a `#fcfced`
    application background and `#6c6d6d` toolbar buttons.
-   Continue is vertically centered; popup width is constrained to the
    window, option text wraps, and the selected label is clipped to its
    bounds with a full-text tooltip.
-   Inspector Notes editor is initially 1.6× larger and scales down
    proportionally when the available width or height is insufficient,
    retaining a 6 px gap before the Timing & Continue column.

### Unreleased --- Stage 4.3b2 Fix1: compile corrections (Windows validation completed)

-   Added the required mutable borrow when passing `streams` to
    `request_sparse_player_retirement` in `audio_worker_loop`.
-   Updated the Production Runtime Bridge test's `SamplesBuffer::new`
    arguments for Rodio 0.23 using `NonZeroU16` and `NonZeroU32`.
-   Removed the unused `rodio::Source` import.
-   Only `src/audio/engine.rs` and `src/audio/sparse_runtime_bridge.rs`
    changed; production audio behavior was not redesigned.
-   `git apply --check`, `git apply` and `git diff --check` passed on
    the exact uploaded source archive. The user subsequently confirmed
    `cargo fmt`, 348 passed / 0 failed / 2 ignored, and successful
    `cargo check` / `cargo build`.

This file records user-facing changes between TaSQ releases.

### Unreleased --- Stage 4.3b2 Production Runtime Bridge (Windows validation completed)

-   The Production Runtime Bridge connects prepared Cue payloads to one
    shared Sparse Renderer source on the ASIO endpoint mixer. Legacy
    Rodio remains the default; Sparse is enabled only with
    `TASQ_SPARSE_RUNTIME=1`.
-   User-run Windows validation reported 348 passed, 0 failed and 2
    ignored; `cargo check` and `cargo build` passed.
-   Manual Legacy and Sparse testing through DVS ASIO covered 1 / 4 / 5
    / 6 / 7 simultaneously sounding Cues without observed slowdown;
    synchronization was preserved. Sparse logs recorded up to 24 active
    Cues; one measured callback window averaged 841.45 µs, peaked at
    2573 µs and had zero over-budget callbacks.
-   Final physical Dante hardware regression remains part of Stage
    4.3b5.

### Unreleased --- Stage 4.3b2b Internal Development (Not Part of Release 0.9.1)

-   Stage 4.3a Sparse Cue Control Bridge was accepted after user-run
    Windows validation of Fix1, but remains test-only; the production
    Audio Engine is unchanged. The Reaper acknowledgement test passed
    20/20 consecutive runs; Ownership passed 15/15; the full suite
    reported 342 passed, 0 failed, and 2 intentionally ignored.
    `cargo check` and `cargo build` succeeded. Fix1 resolves a timing
    race in the test synchronization; it is not a DVS fix or production
    integration.
-   Stage 4.3b1 Split Render / Control Ownership & Reaper ACK Bridge was
    accepted after user-run Windows validation: Ownership 18/18; Reaper
    7/7; Runtime Contract 19/19; the full suite reported 345 passed, 0
    failed, and 2 intentionally ignored. `cargo fmt`, `cargo check`, and
    `cargo build` succeeded.
-   Stage 4.3b2a Production Ownership Foundation was accepted after
    Windows validation. The Contract, Reaper, and split Render / Control
    Ownership foundations are included in production compilation; the
    compatibility facade remains test-only. The full suite reported 345
    passed, 0 failed, and 2 intentionally ignored. Live playback was not
    switched to Sparse Runtime.
-   Stage 4.3b2b Source Preparation Pipeline passed automated Windows
    validation: source preparation 2/2; Channel Router 44/44; Time/Pitch
    13/13; full suite 347 passed, 0 failed, and 2 intentionally ignored.
    `cargo fmt --all -- --check`, `cargo check`, and `cargo build`
    passed; the `PreparedCueSource.source_channels` `dead_code` warning
    remains. Manual listening through the Dante system was clean up to
    four simultaneous Cues; crackle/distortion was reported above four.
    At five instances, 856/1,665 callbacks (51.4%) exceeded the 2.67 ms
    budget; at six, 1,255/1,359 (92.3%) did so. Maximum callback
    processing time was 4.757 ms. Endpoint losses/recoveries/failures
    were zero; no reliable hardware underrun counter is exposed. The
    Anna ASTI MP3 decoder warning is not treated as proof of a TaSQ
    audio defect; the user heard the suspected artifact on another
    device as well, making source media a plausible but unverified
    cause. The diagnostic performance report recorded zero MIDI
    batches/events and zero OSC activity; this describes that log
    capture only. Separate user-confirmed hardware checks established
    MIDI Output → Allen & Heath dLive S5000 + DM32 and OSC Output →
    Resolume Arena. MIDI input/controller mapping through `nanoKONTROL2`
    was not exercised in that performance session. MIDI/OSC Output are
    working subsystems and are outside the Sparse optimization scope.
    The user additionally confirmed Speed/Pitch and Volume Automation
    working correctly on Anna ASTI and Sofia Rotaru. Playback of a real
    six-channel source file is deferred: routing to the intended
    physical outputs has already been verified and is not a current
    blocker. Sparse Runtime's purpose is to eliminate Dante playback
    slowdown as concurrent Cue count increases; production integration
    is still pending. Legacy Rodio remains the production playback path
    for now.
-   Stage 4.2b1 Bounded Reaper Handoff passed user-run Windows
    validation: 7/7 new tests; the full suite reported 313 passed and 2
    intentionally ignored.
-   Stage 4.2b2 Move-only Cue Source Ownership was accepted after
    Windows validation: Ownership 12/12; Reaper 7/7; Runtime Pump 12/12;
    Runtime Contract 19/19; Sparse Mixer 11 passed, 1 ignored; full
    suite 325 passed, 0 failed, 2 ignored. `cargo fmt --check`,
    `cargo check`, and `cargo build` succeeded.
-   Stage 4.2b3 Sparse Endpoint Renderer was accepted after user-run
    Windows validation: Renderer 5/5; Runtime Pump 13/13; Ownership
    12/12; Reaper 7/7; Runtime Contract 19/19; Sparse Mixer 11 passed, 1
    ignored; full suite 331 passed, 0 failed, 2 ignored. Synthetic tests
    confirmed sample-level parity and fan-out 16/32/64/128.
-   Stage 4.2b4 Lifecycle & Stress Testing was accepted after Windows
    validation: Renderer 9/9; Ownership 15/15; Reaper 7/7; Runtime Pump
    13/13; Runtime Contract 19/19; Sparse Mixer 11 passed and 1
    intentionally ignored; full suite 340 discovered, 338 passed, 0
    failed, and 2 intentionally ignored. `cargo fmt`,
    `cargo fmt --check`, `cargo check`, and `cargo build` succeeded. The
    stage remains test-only and does not change the production playback
    path.
-   The Stage 4.2a command pump now has a 64-command budget per endpoint
    frame boundary; atomic PlayBatch behavior remains a separate task.
-   Stage 5 has been added to the roadmap: native Reverb, Delay,
    Compressor, Gate, and Limiter; Cue/Master Insert, Send, and Return;
    Reverb/Delay tails after natural EOF; and a generic MIDI Map Mode
    for controllers from different manufacturers. These are plans, not
    Preview 0.9.1 features. Gated Reverb and MIDI panning are out of
    scope.
-   These are internal development steps: no user-facing feature,
    production playback path, or DVS behavior has changed. Test-only
    prototypes are not shipped features.

### 0.9.1 Preview --- Release Preparation

**Status:** candidate Preview Release; the final build and regression
testing still need to be completed.

#### Release Documentation

-   Added a project overview and user-facing feature description.
-   Separated tested features, known limitations, and features in
    development.
-   Set the target package version to `0.9.1`.

#### Routing Documentation Clarification (No Runtime Change)

-   Clarified that 16 outputs are a mandatory validation scenario for
    the future Sparse Mixer, not a software maximum.
-   The planned architecture does not introduce an artificial
    16-destination cap; the actual output count should follow endpoint
    and driver/backend capabilities.
-   This records design intent only. It is not a shipped or verified
    Preview 0.9.1 feature. Testing above 16 outputs and production
    integration remain pending.

#### Important Notes About This Version

Changing the version number alone does not change Audio Engine behavior.
The prepared version-bump patch updates version metadata only and does
not modify playback logic.

The complete list of code changes for 0.9.1 must be reconciled with the
previously published version before the GitHub Release is published.
Until that comparison is complete, do not attribute new features to this
release solely because they are present in the current development
source.

#### Known Limitations

-   DVS performance under high multichannel load requires further
    testing.
-   Sparse Mixer has not yet been integrated into the production Audio
    Engine.
-   Inter-device synchronization and several Playlist features are still
    in development.
-   MIDI Time Code (MTC) Output Cue has been added to the future
    development plan; it is not implemented in version 0.9.1.
-   Text Score / Cue Sheet export to PDF/DOCX and editable user
    templates have been added to the future development plan; they are
    not implemented in version 0.9.1.

See [KNOWN_ISSUES.md](KNOWN_ISSUES.md) for details.

### 0.9.0

The 0.9.0 change history will be completed after checking its published
source code and release notes. Unverified changes are intentionally not
listed here.
