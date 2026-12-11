# TaSQ — Theatre Show Cue

## Русская версия

**TaSQ** — программа для управления аудиособытиями (Cue), группами и последовательностями воспроизведения на театральных, концертных и других live-мероприятиях.

- **Версия:** `0.9.2 Preview`
- **Платформа:** Windows x64
- **Статус:** предварительная версия; совместимость зависит от аудиооборудования и драйверов.

### Основные возможности

- Создание и управление Audio Cue, группами и последовательностями.
- Режимы Normal, Playlist, All Cues и Timeline; Auto-Continue и Auto-Follow.
- Одновременное воспроизведение нескольких Audio Cue, Loop, Pause / Resume, Stop и StopFade.
- Управление громкостью, Cue Trim, маршрутизацией, Speed / Pitch и Volume Automation.
- Изменение Playback Fade In / Fade Out и кривых во время воспроизведения.
- Два аудиодвижка: Legacy (Rodio) и Sparse Runtime.
- MIDI Output и OSC Output.
- Сохранение выбора аудиодвижка отдельно для приложения и каждого проекта.
- Индивидуальный выбор выходного устройства для Audio Cue.
- Событийное обнаружение аудиоустройств, индикация проблем endpoint и восстановление в проверенных конфигурациях.
- MIDI Learn для основных транспортных и навигационных команд.

### Аудиодвижки

**Legacy (Rodio)** поддерживает доступные в текущей сборке Windows-аудиоинтерфейсы через ASIO, WASAPI и DirectSound.

**Sparse Runtime** предназначен для многоканального воспроизведения и в текущей Windows-версии работает только с ASIO. Автоматического переключения Sparse на Legacy при ошибке нет. Сменить движок можно после остановки всех Cue.

Настройка приложения задаёт движок по умолчанию. Проект сохраняет собственный выбор и восстанавливает его при повторном открытии.

### Разработка

В работе остаются runtime-изменения Loop, Loop Region, Loop Count и границ Start / End, а также Seek по Waveform во время воспроизведения. Разрабатываются собственные DSP-эффекты и маршрутизация FX, универсальное назначение MIDI-контроллеров, дополнительные функции Playlist и экспорт партитуры. Полный список приведён в [FEATURES.md](FEATURES.md).

### Известные ограничения

- При высокой нагрузке Dante Virtual Soundcard Legacy может замедлять воспроизведение при пяти и более одновременно звучащих Cue.
- Sparse прошёл проверку в отдельных сценариях с DVS ASIO, однако это не является гарантией для всех Dante / ASIO-конфигураций и не заменяет проверку с физическим Dante-оборудованием.
- Совместимость со всеми аудиоинтерфейсами, драйверами и конфигурациями каналов не гарантируется.
- Текущая Preview-версия предназначена для Windows; macOS-версия не входит в её состав.

Актуальные ограничения и рекомендации собраны в [KNOWN_ISSUES.md](KNOWN_ISSUES.md). Состояние реализованных и планируемых функций — в [FEATURES.md](FEATURES.md). История изменений — в [CHANGELOG.md](CHANGELOG.md).

### Перед использованием

1. Начните с копии проекта или отдельного тестового проекта.
2. Проверьте аудиоинтерфейс, тип драйвера, частоту дискретизации, размер буфера и маршрутизацию.
3. Проверьте GO, Stop, Pause / Resume, Loop и автоматизацию на конфигурации, которая будет использоваться на площадке.
4. Храните резервные копии проектов.
5. Не используйте Preview-сборку как единственную систему воспроизведения ответственного мероприятия без предварительной проверки на целевом оборудовании.

### Сообщить о проблеме

При описании проблемы укажите версию TaSQ и Windows, модель и драйвер аудиоинтерфейса, частоту дискретизации, размер буфера, число выходных каналов, количество одновременно звучащих Cue и шаги для повторения. Диагностические материалы прикладывайте только после удаления личных данных, локальных путей и конфиденциального содержимого проектов.

### Лицензия и распространение

Использование и распространение регулируются лицензией, размещённой в репозитории. Если файл лицензии отсутствует, не следует считать исходный код свободным для использования, изменения или распространения.

---

## English version

**TaSQ** is an application for controlling audio cues, groups, and playback sequences in theatre, concerts, and other live events.

- **Version:** `0.9.2 Preview`
- **Platform:** Windows x64
- **Status:** Preview release; compatibility depends on the audio hardware and drivers.

### Main features

- Create and manage Audio Cues, groups, and playback sequences.
- Normal, Playlist, All Cues, and Timeline modes; Auto-Continue and Auto-Follow.
- Simultaneous playback of multiple Audio Cues, Loop, Pause / Resume, Stop, and StopFade.
- Volume, Cue Trim, routing, Speed / Pitch, and Volume Automation controls.
- Live editing of Playback Fade In / Fade Out and fade curves.
- Two playback engines: Legacy (Rodio) and Sparse Runtime.
- MIDI Output and OSC Output.
- Separate playback-engine preferences for the application and each project.
- Per-Cue output-device selection.
- Event-driven audio-device detection, endpoint issue indicators, and recovery in selected configurations.
- MIDI Learn for core transport and navigation commands.

### Playback engines

**Legacy (Rodio)** supports the Windows audio backends available in the current build: ASIO, WASAPI, and DirectSound.

**Sparse Runtime** is designed for multichannel playback and currently supports ASIO only on Windows. It does not silently fall back to Legacy if initialization fails. The playback engine can be changed only after all Cues have stopped.

The application setting defines the default engine. Each project stores its own selection and restores it when reopened.

### Development

Remaining live-editing work includes Loop, Loop Region, Loop Count, Start / End boundaries, and Waveform Seek during playback. Native DSP effects and FX routing, generic MIDI controller mapping, and additional Playlist and score-export features are also in development. See [FEATURES.md](FEATURES.md) for the current list.

### Known limitations

- Under high Dante Virtual Soundcard load, Legacy may slow down when five or more Cues are sounding simultaneously.
- Sparse has passed selected DVS ASIO scenarios, but this does not guarantee operation with every Dante / ASIO configuration or replace testing with physical Dante hardware.
- Compatibility with every audio interface, driver, and channel configuration is not guaranteed.
- This Preview version targets Windows; a macOS version is not included.

Current limitations and recommendations are listed in [KNOWN_ISSUES.md](KNOWN_ISSUES.md). The status of implemented and planned features is in [FEATURES.md](FEATURES.md). Version history is in [CHANGELOG.md](CHANGELOG.md).

### Before using TaSQ

1. Start with a copy of your project or a separate test project.
2. Check the audio interface, driver type, sample rate, buffer size, and routing.
3. Test GO, Stop, Pause / Resume, Loop, and automation with the configuration intended for the venue.
4. Keep backup copies of your projects.
5. Do not rely on a Preview build as the only playback system for a critical show until it has been tested on the target hardware.

### Reporting an issue

Include the TaSQ and Windows versions, audio-interface model and driver, sample rate, buffer size, output-channel count, number of simultaneously sounding Cues, and reproduction steps. Attach diagnostic material only after removing personal data, local paths, and confidential project content.

### License and distribution

Use and distribution are governed by the license published in the repository. If no license file is present, do not assume that the source code may be freely used, modified, or redistributed.
