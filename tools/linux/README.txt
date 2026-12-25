Furl {version} for Linux: rolls files up tight

    ./furl a photos.furl Pictures      create an archive, or add to it
    ./furl x photos.furl               extract
    ./furl                             all commands

There is nothing to install. To have it everywhere, copy "furl" to ~/.local/bin or /usr/local/bin.

It needs a processor with AVX2 (Intel since 2013, AMD since 2015) and a distribution with glibc 2.17 or newer, that is nearly every one since 2014 but
Alpine.

.furl and .zip work without anything else. For .tar.gz, .7z, .rar, .iso and others Furl uses libraries if they are installed:
    libarchive.so.13    Debian, Ubuntu: libarchive13 or libarchive13t64; Fedora: libarchive; Arch: libarchive
    7z.so               version 23 or newer of the package 7zip; opens a few more kinds, and makes .7z archives readable with a password

Archives are the same as those of Furl for Windows, and can be opened there. The rights of files and symbolic links in folders are kept (Windows leaves
links out and says so). If you name a link yourself, what it leads to goes into the archive. Owners, extended attributes and hard links are not kept: a file
with several names comes out as several files. Devices, pipes and sockets are skipped.

Furl is free software under the MIT License: https://github.com/rockenrooster/Furl
