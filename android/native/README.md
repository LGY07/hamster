# hamster-android-native

Android JNI library connecting the Kotlin application to rat sessions, media,
input capture, microphone upload and physical USB forwarding. Built as a cdylib
for Android and an rlib for host-side checks.

See [Android build instructions](../README.md) and the
[protocol](../../docs/PROTOCOL.zh-CN.md).

Copyright (c) 2026 UrsusFeline. Licensed under MIT OR Apache-2.0;
see LICENSE-MIT and LICENSE-APACHE. Dependencies retain their own licenses.

Native module ownership, queue limits and remaining copies are documented in the
[data path](../../AGENTS.md#数据路径调度与资源边界) and
[workspace architecture](../../AGENTS.md#项目结构与职责). Pyro video packets cross
the Kotlin queue as bounded, single-use native tokens; MediaCodec/audio and CPU
pixel output still involve copies.
