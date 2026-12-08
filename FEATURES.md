# TaSQ --- возможности и состояние функций

**Язык / Language:** Русский ниже · English follows

## Русская версия

Этот документ описывает состояние функций TaSQ для пользователей.
Отметка о проверке означает, что функция проходила испытания в
конкретных сценариях. Она не является гарантией работы на любом
компьютере, аудиоинтерфейсе или драйвере.

### 1. Реализовано и проверено в отдельных сценариях

#### Управление Cue и группами

-   [x] Создание и воспроизведение Audio Cue.
-   [x] Работа с группами событий.
-   [x] Режимы Normal, Playlist, All Cues и Timeline.
-   [x] Auto-Continue и Auto-Follow на событиях Group в проверенных
    режимах.
-   [x] Выделение следующего события, которое оператор должен запустить
    вручную, после автоматической цепочки группы.
-   [x] Сохранение и повторное открытие тестовых проектов.
-   [x] Stop отдельной Cue и Stop All.

#### Аудиовоспроизведение

-   [x] Одновременное воспроизведение нескольких Audio Cue.
-   [x] Infinite Loop для аудиособытий.
-   [x] Pause / Resume для отдельных событий и нескольких событий.
-   [x] StopFade для плавной остановки; отсутствие слышимых щелчков
    подтверждено пользователем в проверенных тестах.
-   [x] Volume Automation во время воспроизведения.
-   [x] Time/Pitch и автоматизация в проверенных сценариях.
-   [x] Изменение маршрутизации и уровней во время воспроизведения в
    проверенных сценариях.
-   [x] Глобальная громкость Master Volume с целочисленной шкалой
    0--100%.
-   [x] Индивидуальный уровень Cue Trim в dB.

#### MIDI и OSC

-   [x] MIDI Output проверен на Allen & Heath dLive S5000 + DM32.
-   [x] OSC Output проверен с Resolume Arena.

#### Аудиодрайверы и оборудование

В пользовательских тестах использовались ASIO, WASAPI и DirectSound, а
также несколько аудиоинтерфейсов, включая Focusrite Scarlett 2i2, TASCAM
US-4x4, TASCAM US-366, Sound Blaster Omni, Gigaport EX и Dante Virtual
Soundcard.

Наличие устройства в списке тестирования не означает, что все его
режимы, драйверы и конфигурации полностью проверены.

#### Длительный тест Loop

В одном из длительных тестов одновременно воспроизводились 12 Audio Cue
на TASCAM US-366 ASIO при 48 kHz и буфере 256 frames. Продолжительность
составила около 4 часов 23 минут. В логах зафиксированы 764 общие
границы Loop на каждую Cue; application-level PCM prefetch underruns и
callback over-budget события в этом тесте не зарегистрированы.

Это результат конкретного теста, а не гарантия аналогичной
производительности на любой системе.

### 2. В разработке

Следующие возможности не следует считать доступными в текущей
Preview-сборке:

-   \[\~\] **Windows Audio Device Recovery monitor** --- событийное
    обновление реестра через `IMMNotificationClient`; двухсекундный
    reconnect polling удалён, 60-секундный fallback сохранён. Runtime
    Worker health отображается красной рамкой для Audio Cue проблемного
    endpoint, даже если виртуальный ASIO endpoint остаётся `Available`.
    Пользователь подтвердил ручное восстановление TASCAM US-366 и
    появление DVS error outline. Полная Windows suite после Runtime
    Health Indicator Fix1: 369 passed, 0 failed, 2 ignored;
    `cargo check` и `cargo build` прошли. Автоматическое восстановление
    DVS после исчерпания пяти попыток остаётся открытым: подготовлен
    one-shot Worker probe после каждого registry scan, включая unchanged
    snapshot, manual Refresh Devices и 60-second fallback. Probe
    использует точный stable endpoint ID, не сбрасывает исходный
    пяти-попыточный budget и не переинициализирует ASIO host глобально;
    Windows tests и ручная проверка нового PATCH ожидаются.

-   \[\~\] **Sparse Runtime / Production ASIO Bridge** --- интеграция
    production playback выполнена в Stage 4.3b2. Windows-проверка: 348
    passed, 0 failed, 2 intentionally ignored; `cargo check` и
    `cargo build` прошли. Пользователь вручную проверил Legacy и Sparse
    через DVS ASIO при 1 / 4 / 5 / 6 / 7 одновременно звучащих Cue:
    замедления не наблюдалось, синхронизация сохранилась. В логах
    зафиксировано до 24 активных Sparse Cue; в одном окне callback
    average 841.45 µs, maximum 2573 µs, over-budget 0. Legacy остаётся
    default. Stage 4.3b5 добавляет явный выбор Legacy / Sparse в
    Settings → Audio; app preference и project engine сохраняются
    отдельно, project choice имеет приоритет при открытии. Sparse
    доступен только для ASIO в текущей Windows-сборке. Скрытого
    fallback на Legacy нет: ошибка блокирует новые старты и предлагает
    оператору явно выбрать Legacy или повторить инициализацию. PATCH
    подготовлен, Windows validation ожидается. Dante test scope:
    Legacy максимум 4 Cue; нагрузка выше 4 проверяется только на Sparse. Stage 4.3b3 Atomic PlayBatch и UI Polish v53 прошли
    Windows compile/tests после Rebased Fix1 (354 passed, 0 failed, 2
    ignored). Для двух дефектов, найденных в Legacy / Sparse логах,
    подготовлен отдельный Audio Fix2; UI Polish Fix1 добавляет ручное
    изменение размера Inspector Notes. Windows verification этих
    последних PATCH ещё ожидается. **Масштабирование Routing:** 16
    output destinations --- обязательный тестовый сценарий, а не
    программный лимит. В Stage 4.2b3 синтетические тесты 16 / 32 / 64 /
    128 destinations прошли; это не подтверждение аппаратной поддержки.
    Искусственный предел в 16 выходов не планируется; фактическое число
    определяется endpoint/backend.

-   \[\~\] **Playback Engine Selector (Stage 4.3b5)** --- код выбора
    Legacy / Sparse, separate application-default and project-engine persistence, ASIO capability gate,
    запрет скрытого fallback и error prompt подготовлены. Ожидаются
    Windows compile/tests и ручная регрессия переключения движка.

-   [ ] **До 256 одновременно звучащих Audio Cue на одном endpoint** ---
    целевой показатель будущего движка. Это не реализованный лимит
    текущей версии и не ограничение общего количества Cue в проекте.
    Одна Cue считается одним audio slot независимо от числа выходов, на
    которые она маршрутизируется; число Cue slots не ограничивает
    количество output destinations.

-   [ ] **Межустройственная синхронизация** --- согласование
    воспроизведения между независимыми аудиоустройствами.

-   [ ] **Playlist Random** --- случайный порядок воспроизведения Audio
    Cue в Playlist Group.

-   [ ] **Playlist Group Infinite Loop** --- бесконечное повторение
    содержимого Playlist Group.

-   [ ] **Crossfade в Playlist Group** --- плавный переход между
    аудиособытиями.

-   [ ] **Undo / Redo** --- отмена и повтор изменений проекта.

-   [ ] **Waveform Seek во время воспроизведения** --- переход к
    выбранной позиции без остановки Cue.

-   [ ] **Automatic Silence Trim** --- автоматическое пропускание тишины
    в начале и конце аудиофайла с возможностью включения и отключения.

-   [ ] **Windows file association** --- открытие проекта `.tsq` двойным
    щелчком.

-   [ ] **Single Instance** --- передача открываемого проекта уже
    запущенному экземпляру TaSQ.

-   [ ] **Улучшение Save as Bundle** --- единое имя папки проекта и
    файла проекта.

-   [ ] **MIDI Time Code (MTC) Output Cue** --- отдельный тип события
    для передачи MIDI Time Code внешним устройствам и программам.
    Планируется поддержка Quarter Frame, Full Frame/Locate, выбора frame
    rate и Timecode Offset. Точное поведение транспорта и границы первой
    версии будут определены на этапе проектирования.

-   [ ] **Text Score / Cue Sheet Export** --- экспорт текстовой
    партитуры проекта в PDF и DOCX.

-   [ ] **Custom Export Templates** --- редактирование пользовательских
    шаблонов текстовой партитуры, включая выбор выводимых полей и
    настройки оформления. Точный состав настроек будет определён при
    проектировании.

-   [ ] **Native DSP Effects & Routing** --- собственные Reverb, Delay,
    Compressor, Gate и Limiter; Cue Insert / Send / FX Return и Master
    Insert / Send / Return. Reverb/Delay tails должны продолжать звучать
    после естественного окончания исходной Cue. Gated Reverb не входит в
    согласованный scope; обязательная зависимость от VST не планируется.

-   [ ] **Generic MIDI Learn / MIDI Map Mode** --- отдельный режим
    назначения MIDI-сообщений на фейдеры, потенциометры, кнопки, команды
    и параметры эффектов. Поддержка любого MIDI-контроллера, доступного
    системе как MIDI input; конкретные типы сообщений и расширенная
    обработка NRPN/RPN/SysEx будут определены при проектировании.
    MIDI-панорамирование не планируется: физические выходы назначаются
    через I/O Routing.

### 3. Что пока не заявляется как доступная возможность

-   Полноценная межустройственная синхронизация независимых
    аудиоустройств.
-   Гарантированная работа любого количества Cue через Dante Virtual
    Soundcard.
-   Универсальная гарантия производительности Sparse на любых Dante /
    ASIO конфигурациях до завершения Stage 4.3b5 hardware regression.
-   MIDI Time Code (MTC) Output.
-   Экспорт Text Score / Cue Sheet в PDF и DOCX.
-   Редактирование пользовательских шаблонов Text Score.
-   Native DSP Effects и Cue/Master FX routing.
-   Generic MIDI Map Mode для параметров и элементов интерфейса.
-   macOS-версия.

### 4. Как читать статусы

  ---------------------------------------------------------------------
  Статус                             Значение
  ---------------------------------- ----------------------------------
  Реализовано и проверено            Функция прошла указанные тестовые
                                     сценарии

  В разработке                       Функция запланирована или
                                     находится в процессе реализации

  Не заявляется                      Функция пока отсутствует либо её
                                     работа не подтверждена
  ---------------------------------------------------------------------

Для известных ограничений и рекомендаций по тестированию см.
[KNOWN_ISSUES.md](KNOWN_ISSUES.md).

------------------------------------------------------------------------

## English Version

This document describes the user-facing status of TaSQ features. A
checked item means that the feature has been tested in specific
scenarios. It does not guarantee operation on every computer, audio
interface, or driver.

### 1. Implemented and Tested in Specific Scenarios

#### Cue and Group Management

-   [x] Create and play Audio Cues.
-   [x] Work with cue groups.
-   [x] Normal, Playlist, All Cues, and Timeline modes.
-   [x] Group Auto-Continue and Auto-Follow in the tested modes.
-   [x] Select the next cue that requires manual operator action after a
    group's automatic sequence.
-   [x] Save and reopen test projects.
-   [x] Stop an individual Cue and Stop All.

#### Audio Playback

-   [x] Simultaneous playback of multiple Audio Cues.
-   [x] Infinite Loop for audio events.
-   [x] Pause / Resume for individual cues and multiple cues.
-   [x] StopFade for smooth stopping; the user reported no audible
    clicks in the tested scenarios.
-   [x] Volume Automation during playback.
-   [x] Time/Pitch and automation in the tested scenarios.
-   [x] Routing and level changes during playback in the tested
    scenarios.
-   [x] Global Master Volume with an integer 0--100% scale.
-   [x] Individual Cue Trim level in dB.

#### MIDI and OSC

-   [x] MIDI Output tested with an Allen & Heath dLive S5000 + DM32.
-   [x] OSC Output tested with Resolume Arena.

#### Audio Drivers and Hardware

User testing included ASIO, WASAPI, and DirectSound, as well as several
audio interfaces, including Focusrite Scarlett 2i2, TASCAM US-4x4,
TASCAM US-366, Sound Blaster Omni, Gigaport EX, and Dante Virtual
Soundcard.

The presence of a device in this test list does not mean that every
operating mode, driver, or configuration has been fully tested.

#### Long-Duration Loop Test

In one long-duration test, 12 Audio Cues played simultaneously on a
TASCAM US-366 ASIO interface at 48 kHz with a 256-frame buffer. The test
lasted approximately 4 hours and 23 minutes. Logs recorded 764 shared
loop boundaries per Cue; no application-level PCM prefetch underruns or
callback over-budget events were recorded during that test.

This is a result from one specific test, not a guarantee of equivalent
performance on every system.

### 2. In Development

The following features should not be considered available in the current
Preview build:

-   \[\~\] **Windows Audio Device Recovery monitor** --- event-driven
    registry refresh through `IMMNotificationClient`; the two-second
    reconnect polling loop has been removed and the 60-second fallback
    remains. Runtime Worker health is shown as a red Cue List outline
    for Audio Cues routed to a failed endpoint, even when a virtual ASIO
    endpoint remains enumerated as Available. The user manually
    confirmed TASCAM US-366 recovery and DVS error indication. Full
    Windows suite after Runtime Health Indicator Fix1: 369 passed, 0
    failed, 2 ignored; `cargo check` and `cargo build` passed. Automatic
    DVS recovery after the five attempts are exhausted remains open. A
    one-shot Worker-open probe after every completed registry scan is
    prepared, including unchanged snapshots, manual Refresh Devices, and
    the 60-second fallback. It uses the exact stable endpoint ID, does
    not reset the original five-attempt budget, and does not globally
    reinitialize the ASIO host. Windows tests and manual verification of
    this new patch are pending.

-   \[\~\] **Sparse Runtime / Production ASIO Bridge** --- production
    playback integration was implemented in Stage 4.3b2. Windows
    validation: 348 passed, 0 failed, 2 intentionally ignored;
    `cargo check` and `cargo build` passed. The user manually tested
    Legacy and Sparse through DVS ASIO with 1 / 4 / 5 / 6 / 7
    simultaneously sounding Cues: no slowdown was observed and
    synchronization was preserved. Logs recorded up to 24 active Sparse
    Cues; one callback window averaged 841.45 µs, peaked at 2573 µs and
    had zero over-budget callbacks. Legacy remains the default. Stage
    4.3b5 adds separate application-default and current-project
    Legacy / Sparse selectors with independent persistence. Sparse currently requires ASIO on Windows;
    hidden fallback is prohibited and engine errors block new playback
    until the operator chooses an action. The selector PATCH awaits
    Windows validation. Dante verification tests Legacy only up to four
    Cues and Sparse above four Cues. Stage 4.3b3 Atomic
    PlayBatch is prepared separately and awaits Windows verification.
    **Routing scalability:** 16 output destinations are a mandatory test
    scenario, not a software limit. Stage 4.2b3 synthetic tests for 16 /
    32 / 64 / 128 destinations passed; this does not establish hardware
    support. No artificial 16-output cap is intended; the actual count
    follows the endpoint/backend capabilities.

-   [ ] **Up to 256 simultaneously active Audio Cues on one endpoint**
    --- a target for the future engine. This is not an implemented limit
    in the current version and does not limit the total number of Cues
    in a project. One Cue occupies one audio slot regardless of how many
    output destinations it uses; Cue-slot capacity does not cap routing
    fan-out.

-   [ ] **Inter-device synchronization** --- synchronization of playback
    across independent audio devices.

-   [ ] **Playlist Random** --- randomized Audio Cue order in a Playlist
    Group.

-   [ ] **Playlist Group Infinite Loop** --- repeat the contents of a
    Playlist Group indefinitely.

-   [ ] **Playlist Crossfade** --- smooth transitions between audio
    events.

-   [ ] **Undo / Redo** --- undo and restore project edits.

-   [ ] **Waveform Seek during playback** --- jump to a selected
    position without stopping the Cue.

-   [ ] **Automatic Silence Trim** --- automatically skip silence at the
    beginning and end of an audio file, with an enable/disable setting.

-   [ ] **Windows file association** --- open a `.tsq` project by
    double-clicking it.

-   [ ] **Single Instance** --- pass an opened project to an already
    running TaSQ instance.

-   [ ] **Improved Save as Bundle** --- use the same name for the
    project folder and project file.

-   [ ] **MIDI Time Code (MTC) Output Cue** --- a dedicated cue type for
    sending MIDI Time Code to external devices and applications. Planned
    scope includes Quarter Frame, Full Frame/Locate, frame-rate
    selection, and Timecode Offset. Transport behavior and the exact
    scope of the first implementation will be defined during design.

-   [ ] **Text Score / Cue Sheet Export** --- export the project's text
    score to PDF and DOCX.

-   [ ] **Custom Export Templates** --- edit user-defined text-score
    templates, including selected output fields and formatting options.
    The exact settings will be defined during design.

-   [ ] **Native DSP Effects & Routing** --- built-in Reverb, Delay,
    Compressor, Gate, and Limiter; Cue Insert / Send / FX Return and
    Master Insert / Send / Return. Reverb/Delay tails should continue
    after the source Cue reaches natural EOF. Gated Reverb is outside
    the agreed scope; a VST dependency is not planned for the initial
    native-effects implementation.

-   [ ] **Generic MIDI Learn / MIDI Map Mode** --- a dedicated mapping
    mode for assigning MIDI messages to faders, knobs, buttons,
    commands, and effect parameters. It should work with any controller
    exposed by the system as a MIDI input device. The exact message
    matrix and advanced NRPN/RPN/SysEx handling will be defined during
    design. MIDI panning is not planned: physical output assignment
    remains in I/O Routing.

### 3. Features Not Currently Available

-   Full synchronization between independent audio devices.
-   Guaranteed operation with any number of Cues through Dante Virtual
    Soundcard.
-   A universal Sparse performance guarantee across all Dante / ASIO
    configurations before Stage 4.3b5 hardware regression is complete.
-   MIDI Time Code (MTC) Output.
-   Text Score / Cue Sheet export to PDF and DOCX.
-   Editing custom Text Score templates.
-   Native DSP Effects and Cue/Master FX routing.
-   Generic MIDI Map Mode for parameters and UI controls.
-   macOS version.

### 4. Status Definitions

  ---------------------------------------------------------------------
  Status                             Meaning
  ---------------------------------- ----------------------------------
  Implemented and tested             The feature passed the listed test
                                     scenarios

  In development                     The feature is planned or
                                     currently being implemented

  Not available                      The feature is not present or its
                                     operation has not been verified
  ---------------------------------------------------------------------

For known limitations and testing recommendations, see
[KNOWN_ISSUES.md](KNOWN_ISSUES.md).
