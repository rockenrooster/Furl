# Third-party notices

Furl itself is released under the MIT License (`LICENSE`; beside the programs it is called `License.txt`). This lists what others have
contributed to `FurlApp.exe`, `furl.exe` and `Furl.sfx`, and to what comes with them. `Furl.sfx` is a part of every self-extracting archive that Furl
makes; it is built from the same parts as `FurlApp.exe`.

## 7-Zip

`7z.dll`, which lies beside the programs, is the unchanged library of 7-Zip 26.06, Copyright (C) 1999-2026 Igor Pavlov. It is loaded when an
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

## Rust crates

Both programs are built from these crates, `furl.exe` only from ash, windows-sys and windows-link. Each is used under its MIT licence.

| Crate | Version | Licence | Source |
|---|---|---|---|
| windows, windows-collections, windows-core, windows-future, windows-link, windows-numerics, windows-reference, windows-result, windows-strings, windows-sys, windows-threading, windows-time | 0.101.0 | MIT OR Apache-2.0, Copyright (c) Microsoft Corporation | <https://github.com/microsoft/windows-rs> |
| ash (not in `Furl.sfx`) | 0.38.0 | MIT OR Apache-2.0, Copyright (c) 2016 ASH | <https://github.com/ash-rs/ash> |
| serde_json | 1.0.157 | MIT OR Apache-2.0 | <https://github.com/serde-rs/json> |
| serde_core | 1.0.230 | MIT OR Apache-2.0 | <https://github.com/serde-rs/serde> |
| itoa | 1.0.19 | MIT OR Apache-2.0 | <https://github.com/dtolnay/itoa> |
| zmij | 1.0.23 | MIT | <https://github.com/dtolnay/zmij> |
| memchr | 2.8.4 | Unlicense OR MIT, Copyright (c) 2015 Andrew Gallant | <https://github.com/BurntSushi/memchr> |

Crates that are only needed while building (windows-implement, windows-interface, syn, quote, proc-macro2, unicode-ident, embed-resource and
what that needs) are not part of the programs.

## Rust's standard library

Both programs contain parts of the standard library of Rust 1.96.0, Copyright (c) The Rust Project Developers (see
<https://thanks.rust-lang.org>), licensed under MIT OR Apache-2.0 and used under the MIT licence. Its source code is at
<https://github.com/rust-lang/rust>. It contains in turn:

| Part | Licence |
|---|---|
| backtrace | MIT OR Apache-2.0, Copyright (c) 2014 Alex Crichton |
| rustc-demangle 0.1.27 | MIT OR Apache-2.0, Copyright (c) 2014 Alex Crichton |
| hashbrown 0.16.1 | MIT OR Apache-2.0, Copyright (c) 2016 Amanieu d'Antras |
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

The C runtime library of Microsoft Visual C++ is linked into both programs. The installer is made with Inno Setup
(<https://jrsoftware.org/isinfo.php>), Copyright (C) 1997-2026 Jordan Russell, portions Copyright (C) 2000-2026 Martijn Laan.

The icons inside the app come from the fonts Segoe Fluent Icons or Segoe MDL2 Assets of Windows and are drawn at run time; no font is included.
