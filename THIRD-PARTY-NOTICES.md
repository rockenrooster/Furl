# Third-party notices

Furl is distributed under the MIT License (`LICENSE`, called `License.txt` next to the programs). This file lists the third-party components in the Windows and Linux releases: `FurlApp.exe`, `furl.exe`, `FurlNoAVX2.dll`,
`Furl.sfx`, `FurlMenu.dll`, and `furl` and `furl-no-avx2` for Linux. Every self-extracting archive that Furl creates includes `Furl.sfx`.

`FurlNoAVX2.dll` and `Furl.sfx` contain the same components as `FurlApp.exe`. `FurlMenu.dll` contains them too, except for ash, serde_json and the components of serde_json.

## 7-Zip

`7z.dll`, which lies beside the programs for Windows, is the unchanged library of 7-Zip 26.06, Copyright (C) 1999-2026 Igor Pavlov. It is loaded when an
archive needs it. It is licensed under the GNU LGPL, version 2.1 or later, some of its code under BSD licenses, and its code for RAR may not be used
to make a program that creates RAR archives. The licences are in `third_party/7-Zip/License.txt`, beside the programs in
`7-Zip License.txt`. The source code is at <https://www.7-zip.org>.

## zlib and its descendants

Furl opens data that zlib has packed and makes the very same bytes of it again. For that `crates/furl-engine/src/codec/replay` does what the original does: zlib,
Copyright (C) 1995-2024 Jean-loup Gailly and Mark Adler (<https://zlib.net>), zlib-ng (<https://github.com/zlib-ng/zlib-ng>) and its translation zlib-rs, Copyright (C) 2024
Trifecta Tech Foundation (<https://github.com/trifectatechfoundation/zlib-rs>), and the changes that Intel made to zlib, Copyright (C) 2013 Intel Corporation. It was written anew in Rust and contains
none of their code, but it follows their algorithms and settings step by step. So this is an altered version, and none of the above has made or approved it. Their licence:

> This software is provided 'as-is', without any express or implied warranty. In no event will the authors be held liable for any damages arising from the use of this software.
>
> Permission is granted to anyone to use this software for any purpose, including commercial applications, and to alter it and redistribute it freely, subject to the following restrictions:
>
> 1. The origin of this software must not be misrepresented; you must not claim that you wrote the original software. If you use this software in a product, an acknowledgment in the product
>    documentation would be appreciated but is not required.
> 2. Altered source versions must be plainly marked as such, and must not be misrepresented as being the original software.
> 3. This notice may not be removed or altered from any source distribution.

## ZPAQ

Furl opens ZPAQ archives. For that `crates/furl-engine/src/codec/zpaq` does what libzpaq does, which Matt Mahoney has put into the public domain (<https://mattmahoney.net/dc/zpaq.html>). It was written anew in Rust after his specification, and follows
his models and their tables step by step. What the archives of zpaqfranz have besides, and what its programs for LZ4, Zstandard and others expect, comes from the source code of zpaqfranz, Copyright (c) 2022-2025 Franco Corbelli
(<https://github.com/fcorbelli/zpaqfranz>), under the MIT License. Furl contains none of its code.

## Rust crates

The programs for Windows are built from these crates, `furl.exe` only from ash, windows-sys and windows-link. Each is used under its MIT licence.

| Crate | Version | Licence | Source |
|---|---|---|---|
| windows, windows-collections, windows-core, windows-future, windows-link, windows-numerics, windows-reference, windows-result, windows-strings, windows-sys, windows-threading, windows-time | 0.101.0 | MIT OR Apache-2.0, Copyright (c) Microsoft Corporation | <https://github.com/microsoft/windows-rs> |
| ash (not in `Furl.sfx`) | 0.38.0 | MIT OR Apache-2.0, Copyright (c) 2016 ASH | <https://github.com/ash-rs/ash> |
| serde_json | 1.0.157 | MIT OR Apache-2.0 | <https://github.com/serde-rs/json> |
| serde_core | 1.0.230 | MIT OR Apache-2.0 | <https://github.com/serde-rs/serde> |
| itoa | 1.0.19 | MIT OR Apache-2.0 | <https://github.com/dtolnay/itoa> |
| zmij | 1.0.23 | MIT | <https://github.com/dtolnay/zmij> |
| memchr | 2.8.4 | Unlicense OR MIT, Copyright (c) 2015 Andrew Gallant | <https://github.com/BurntSushi/memchr> |

`furl` for Linux is built from these instead, each under its MIT licence as well:

| Crate | Licence | Source |
|---|---|---|
| libc 0.2.191 | MIT OR Apache-2.0, Copyright (c) The Rust Project Developers | <https://github.com/rust-lang/libc> |
| aes 0.9.4 | MIT OR Apache-2.0, Copyright (c) 2018-2024 The RustCrypto Project Developers, Copyright (c) 2018 Artyom Pavlov | <https://github.com/RustCrypto/block-ciphers> |
| aes-gcm 0.11.1 | Apache-2.0 OR MIT, Copyright (c) 2019-2026 The RustCrypto Project Developers | <https://github.com/RustCrypto/AEADs> |
| aead 0.6.1, cipher 0.5.3, crypto-common 0.2.2, digest 0.11.3, universal-hash 0.6.1 | MIT OR Apache-2.0, Copyright (c) 2016-2026 The RustCrypto Project Developers, Copyright (c) 2017 Artyom Pavlov, Copyright (c) 2019 MobileCoin, LLC | <https://github.com/RustCrypto/traits> |
| ctr 0.10.1 | MIT OR Apache-2.0, Copyright (c) 2018-2022 RustCrypto Developers, Copyright (c) 2018 Artyom Pavlov | <https://github.com/RustCrypto/block-modes> |
| ghash 0.6.0, polyval 0.7.3 | Apache-2.0 OR MIT, Copyright (c) 2019-2026 The RustCrypto Project Developers | <https://github.com/RustCrypto/universal-hashes> |
| sha2 0.11.3 | MIT OR Apache-2.0, Copyright (c) 2006-2009 Graydon Hoare, Copyright (c) 2009-2013 Mozilla Foundation, Copyright (c) 2016 Artyom Pavlov, Copyright (c) 2016-2026 The RustCrypto Project Developers | <https://github.com/RustCrypto/hashes> |
| hybrid-array 0.4.16 | MIT OR Apache-2.0, Copyright (c) 2022-2026 The RustCrypto Project Developers | <https://github.com/RustCrypto/hybrid-array> |
| block-buffer 0.12.3, cmov 0.5.4, cpubits 0.1.1, cpufeatures 0.3.2, ctutils 0.4.9, inout 0.2.6, zeroize 1.9.2 | MIT OR Apache-2.0, Copyright (c) 2018-2026 The RustCrypto Project Developers, Copyright (c) 2022 Artyom Pavlov | <https://github.com/RustCrypto/utils> |
| typenum 1.20.1 | MIT OR Apache-2.0, Copyright (c) 2014 Paho Lurie-Gregg | <https://github.com/paholg/typenum> |
| cfg-if 1.0.5 | MIT OR Apache-2.0, Copyright (c) 2014 Alex Crichton | <https://github.com/rust-lang/cfg-if> |

Crates that are only needed while building (windows-implement, windows-interface, syn, quote, proc-macro2, unicode-ident, embed-resource and
what that needs) are not part of the programs.

## Rust's standard library

All programs contain parts of the standard library of Rust 1.96.0, Copyright (c) The Rust Project Developers (see
<https://thanks.rust-lang.org>), licensed under MIT OR Apache-2.0 and used under the MIT licence. Its source code is at
<https://github.com/rust-lang/rust>. It contains in turn:

| Part | Licence |
|---|---|
| backtrace | MIT OR Apache-2.0, Copyright (c) 2014 Alex Crichton |
| rustc-demangle 0.1.27 | MIT OR Apache-2.0, Copyright (c) 2014 Alex Crichton |
| hashbrown 0.16.1 | MIT OR Apache-2.0, Copyright (c) 2016 Amanieu d'Antras |
| addr2line 0.25.1, gimli 0.32.3, object, miniz_oxide 0.8.9, adler2 (only for Linux) | MIT OR Apache-2.0, some of it also under others, Copyright (c) 2016-2018 The gimli Developers, Copyright (c) 2015 The Rust Project Developers, Copyright (c) 2017-2024 Frommi and oyvindln, Copyright (C) Jonas Schievink |
| compiler-builtins | MIT AND Apache-2.0 WITH LLVM-exception |
| tables about the characters of Unicode | Unicode License v3, Copyright © 1991-2024 Unicode, Inc. |

## The MIT licence of the crates and of Rust's standard library

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the
Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## The licence of the tables from Unicode

UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2024 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA
FILES, AND/OR SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE TERMS AND CONDITIONS OF THIS
AGREEMENT. IF YOU DO NOT AGREE, DO NOT DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a copy of data files and any associated documentation
(the "Data Files") or software and any associated documentation (the "Software") to deal in the Data Files or Software
without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the Data Files or Software are furnished to do so,
provided that either (a) this copyright and permission notice appear with all copies of the Data Files or Software, or (b)
this copyright and permission notice appear in associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT
LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT
OR CONSEQUENTIAL DAMAGES, OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF
CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA FILES
OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall not be used in advertising or otherwise to promote
the sale, use or other dealings in these Data Files or Software without prior written authorization of the copyright holder.

## Anything else

The C runtime library of Microsoft Visual C++ is linked into the programs for Windows. The one for Linux contains no library of the system: it loads that
of the computer it runs on, and `libarchive.so.13` and `7z.so` when an archive needs them. The installer is made with Inno Setup
(<https://jrsoftware.org/isinfo.php>), Copyright (C) 1997-2026 Jordan Russell, portions Copyright (C) 2000-2026 Martijn Laan.

The icons inside the app come from the fonts Segoe Fluent Icons or Segoe MDL2 Assets of Windows and are drawn at run time; no font is included.
