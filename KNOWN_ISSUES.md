# TaSQ — известные проблемы и ограничения / Known Issues

## Русская версия

Этот документ содержит актуальные ограничения Preview 0.9.1. Список обновляется по мере развития программы.

### 1. Высокая нагрузка Dante Virtual Soundcard

- В Legacy (Rodio) при пяти и более одновременно звучащих Cue на Dante Virtual Soundcard может возникать замедление воспроизведения и перегрузка аудиоколбэка. В проверенной конфигурации проблема проявлялась при превышении четырёх одновременно звучащих Cue.
- Sparse Runtime прошёл отдельные испытания через DVS ASIO с несколькими одновременно звучащими Cue; в проверенных сценариях замедление не наблюдалось.
- Результаты работы через программный endpoint Dante Virtual Soundcard не подтверждают производительность всей физической Dante-системы и не гарантируют работу на всех ASIO-драйверах. Испытания с физическим Dante-приёмником остаются отдельной проверкой.

Для высокой многоканальной нагрузки на Windows используйте Sparse Runtime с ASIO и заранее проверяйте конфигурацию площадки.

### 2. Ограничения Sparse Runtime

В текущей Windows-версии Sparse Runtime поддерживает только ASIO. Запуск через WASAPI или DirectSound не поддерживается. Автоматического перехода на Legacy при ошибке Sparse нет. Переключение движка доступно только после остановки всех Cue.

### 3. Редактирование активного Audio Cue

Некоторые параметры пока нельзя безопасно изменять во время воспроизведения:

- Изменение Fade In / Fade Out может сбросить текущую слышимую громкость Cue.
- Waveform отображает Fade линейно, даже если выбрана другая кривая огибающей.
- Seek по Waveform во время Playing может создать новый источник в состоянии Pause вместо продолжения воспроизведения с выбранной позиции.
- Изменения Loop, Loop Region, Loop Count и границ Start / End пока не применяются к уже воспроизводящейся Cue в реальном времени.

Volume, Volume Automation, Speed / Pitch и routing / output gain можно изменять во время воспроизведения.

### 4. Восстановление аудиоустройств

Восстановление после потери и повторного подключения проверено на отдельных конфигурациях TASCAM US-366 и Dante Virtual Soundcard. Поведение других физических и виртуальных ASIO-драйверов может отличаться. После восстановления endpoint воспроизведение Cue не запускается автоматически повторно.

### 5. Совместимость и синхронизация

- Проверка отдельных аудиоинтерфейсов и драйверов не является гарантией совместимости со всеми устройствами, частотами дискретизации, размерами буфера и схемами маршрутизации.
- Полная синхронизация между независимыми аудиоустройствами с отдельными аппаратными генераторами тактовой частоты пока не реализована. Долговременное совпадение фазы и отсутствие clock drift не гарантируются.
- Текущая Preview-версия предназначена для Windows. macOS-версия не входит в состав выпуска.

Список функций, которые ещё не реализованы, приведён в [FEATURES.md](FEATURES.md).

### 6. Как сообщить о проблеме

В описании укажите версию TaSQ и Windows, модель аудиоинтерфейса и версию драйвера, тип подключения, частоту дискретизации, размер буфера, количество выходных каналов, число одновременно звучащих Cue и точные шаги для повторения проблемы. Перед отправкой удалите личные данные, локальные пути и конфиденциальное содержимое проектов.

---

## English version

This document lists the current limitations of Preview 0.9.1. It is updated as the application evolves.

### 1. High Dante Virtual Soundcard load

- With Legacy (Rodio), playback may slow down and the audio callback may become overloaded when five or more Cues are sounding simultaneously through Dante Virtual Soundcard. In the tested configuration, the issue appeared above four simultaneously sounding Cues.
- Sparse Runtime has been tested in selected DVS ASIO scenarios with multiple simultaneous Cues; no slowdown was observed in those scenarios.
- Results obtained through the Dante Virtual Soundcard software endpoint do not validate the complete physical Dante system and do not guarantee operation with every ASIO driver. Testing with a physical Dante receiver remains a separate validation step.

For high multichannel loads on Windows, use Sparse Runtime with ASIO and test the exact venue configuration in advance.

### 2. Sparse Runtime limitations

Sparse Runtime currently supports ASIO only in the Windows build. WASAPI and DirectSound are not supported. Sparse does not automatically fall back to Legacy if initialization fails. The playback engine can be changed only after all Cues have stopped.

### 3. Editing an active Audio Cue

Some parameters cannot yet be safely changed during playback:

- Changing Fade In / Fade Out may reset the Cue's current audible level.
- Waveform displays Fade as a linear shape even when another fade curve is selected.
- Seeking in Waveform while Playing may create a replacement source in the Paused state instead of continuing playback from the selected position.
- Changes to Loop, Loop Region, Loop Count, and Start / End boundaries are not yet applied to an already-playing Cue in real time.

Volume, Volume Automation, Speed / Pitch, and routing / output gain can be changed during playback.

### 4. Audio-device recovery

Recovery after device loss and reconnection has been tested with selected TASCAM US-366 and Dante Virtual Soundcard configurations. Behavior may differ with other physical and virtual ASIO drivers. Cue playback does not automatically resume after endpoint recovery.

### 5. Compatibility and synchronization

- Testing selected audio interfaces and drivers does not guarantee compatibility with every device, sample rate, buffer size, or routing configuration.
- Full synchronization between independent audio devices with separate hardware clocks has not yet been implemented. Long-term phase alignment and freedom from clock drift are not guaranteed.
- The current Preview version targets Windows. A macOS version is not included.

See [FEATURES.md](FEATURES.md) for features that have not yet been implemented.

### 6. Reporting an issue

Include the TaSQ and Windows versions, audio-interface model and driver version, connection type, sample rate, buffer size, output-channel count, number of simultaneously sounding Cues, and exact reproduction steps. Remove personal data, local paths, and confidential project content before sharing diagnostic material.
