# Benchmarks by file type

339 folders, each with a single type of file.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds-levels-dark.svg">
  <img alt="Smaller or larger than 7-Zip Ultra? Packages, packed files: Balanced −22%, Maximum −24%, Ultra −31%; Sound: Balanced −13%, Maximum −13%, Ultra −16%; Office files, PDF, mail: Balanced −13%, Maximum −23%, Ultra −32%; Databases, science, maps: Balanced −10%, Maximum −10%, Ultra −18%; Games and 3D: Balanced −9%, Maximum −10%, Ultra −19%; Windows and Linux programs: Balanced −8%, Maximum −8%, Ultra −20%; Photographs and pictures: Balanced −7%, Maximum −11%, Ultra −18%; Other text (JSON, XML, logs): Balanced −7%, Maximum −7%, Ultra −24%; Source code: Balanced −4%, Maximum −4%, Ultra −21%; Programs for ARM, Java, web: Balanced −2%, Maximum −3%, Ultra −15%; Fonts and translations: Balanced −1%, Maximum −2%, Ultra −14%; Video: Balanced +5%, Maximum −4%, Ultra −4%" src="images/kinds-levels-light.svg">
</picture>

Balanced makes 256 of them smaller than 7-Zip Ultra does, and Maximum 273. The [dream sheet](DREAM-SHEET.md) lists what we want to do about the others.

**Did we tune Furl for these files?** For half of them. There are two folders of most file types, with files from different programs. We use the first ones to find out where Furl can get better. The second ones are only measured once a change is finished. The result is the same: at Balanced, the first ones get 7.4% smaller on average than with 7-Zip Ultra, and the second ones 7.1%.

We collected the files on 27 and 28 December 2026 from installed programs, development kits and public files. Most folders have a megabyte or two. Larger folders repeat more, and that's where Furl gains the most. The files belong to others, so we can't publish them. The [public datasets](BENCHMARKS-PUBLIC.md) have numbers you can check yourself.

## All file types

525 MB in 6,303 files. Sizes are compared with 7-Zip Ultra: below zero means smaller. The graphs show the average of both folders. The tables list each of them, and (2) marks the second one.

<details open>
<summary><b>Packages, packed files</b>, 10 kinds: 22% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/packages-packed-files-dark.svg">
  <img alt="Packages, packed files. The table below has the numbers." src="images/kinds/packages-packed-files-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Java packages (.jar) | jar | 17 | 1,256,519 | 1,047,783 | +0.5% | +2.7% | −51.3% | −51.9% | −59.3% |
| Java packages (.jar) | jar (2) | 10 | 1,247,803 | 727,870 | +6.4% | +7.1% | −36.1% | −36.7% | −51.2% |
| NuGet packages, wheels | nupkg-whl | 6 | 1,284,086 | 1,123,748 | +0.5% | +0.6% | −49.5% | −49.5% | −52.3% |
| NuGet packages, wheels | nupkg-whl (2) | 7 | 1,354,870 | 1,186,599 | +2.3% | +1.9% | −38.2% | −38.5% | −46.0% |
| ZIP | zip | 12 | 1,326,887 | 1,143,796 | +0.8% | +0.5% | −31.6% | −32.2% | −39.6% |
| ZIP | zip (2) | 14 | 1,624,634 | 1,498,465 | +0.5% | +0.4% | −37.1% | −37.8% | −49.5% |
| GZIP | gzip | 16 | 1,327,747 | 1,327,998 | +0.2% | −0.1% | −26.5% | −27.2% | −35.7% |
| GZIP | gzip (2) | 13 | 1,270,679 | 1,261,717 | +0.6% | +0.2% | −37.0% | −39.9% | −49.0% |
| MSIX, APPX, APK | msix | 8 | 2,447,854 | 1,509,248 | +9.3% | +2.8% | −30.5% | −32.2% | −45.5% |
| MSIX, APPX, APK | msix (2) | 14 | 1,305,025 | 886,705 | +0.4% | +0.7% | −22.0% | −31.5% | −38.8% |
| TAR | tar | 1 | 6,195,200 | 2,344,465 | +12.2% | +4.9% | −9.0% | −14.4% | −24.0% |
| TAR | tar (2) | 1 | 6,072,320 | 2,744,208 | +8.7% | +1.9% | −15.2% | −17.6% | −25.6% |
| Images of disks | disk-images | 6 | 5,129,079 | 3,859,093 | +3.3% | +3.2% | −0.4% | −0.4% | −1.0% |
| Images of disks | disk-images (2) | 2 | 4,194,304 | 1,136,292 | +25.7% | +7.9% | −15.2% | −15.7% | −24.0% |
| Windows Installer (.msi) | msi | 3 | 1,683,456 | 1,159,953 | +6.8% | +1.9% | −2.6% | −2.7% | −5.6% |
| Windows Installer (.msi) | msi (2) | 9 | 1,409,536 | 820,672 | +0.3% | +7.8% | same | same | same |
| 7z, XZ, Zstandard, BZip2 | zstd-7z-bz2 | 11 | 1,439,232 | 1,218,415 | +0.3% | same | −0.2% | −0.2% | −0.4% |
| 7z, XZ, Zstandard, BZip2 | zstd-7z-bz2 (2) | 15 | 1,293,103 | 1,293,743 | +0.2% | same | same | same | same |
| CAB | cab | 17 | 1,473,503 | 1,338,770 | +0.3% | +1.5% | same | same | same |
| CAB | cab (2) | 4 | 1,768,323 | 1,766,915 | +0.3% | same | same | same | same |

</details>

<details>
<summary><b>Sound</b>, 8 kinds: 13% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/sound-dark.svg">
  <img alt="Sound. The table below has the numbers." src="images/kinds/sound-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| WAV and AIFF, other numbers | sound-other-numbers | 7 | 7,845,748 | 2,477,233 | +44.6% | −41.1% | −41.2% | −41.2% | −41.2% |
| WAV and AIFF, other numbers | sound-other-numbers (2) | 11 | 3,218,562 | 1,820,367 | +24.5% | −17.2% | −30.3% | −31.1% | −31.7% |
| WAV | wav | 23 | 3,284,450 | 2,127,019 | +21.8% | −26.4% | −27.1% | −27.1% | −27.4% |
| WAV | wav (2) | 14 | 4,495,408 | 2,210,846 | +23.7% | −27.1% | −28.5% | −28.6% | −31.0% |
| Sound banks | sound-banks | 1 | 1,048,576 | 846,073 | +9.7% | −5.8% | −24.6% | −24.6% | −24.6% |
| MIDI, tracker music | midi-tracker | 17 | 1,593,850 | 349,764 | +19.8% | +16.8% | −15.5% | −21.4% | −35.2% |
| MIDI, tracker music | midi-tracker (2) | 19 | 207,937 | 55,978 | +28.0% | +7.0% | +0.4% | +0.3% | −18.4% |
| MP3, M4A | mp3-m4a | 17 | 1,288,593 | 1,105,096 | +0.8% | −0.2% | −0.6% | −0.5% | −0.5% |
| MP3, M4A | mp3-m4a (2) | 15 | 1,346,554 | 1,152,123 | +0.7% | −0.4% | −0.6% | −0.5% | −0.5% |
| Opus, AAC | opus-aac | 23 | 570,612 | 561,749 | +0.1% | −0.2% | −0.3% | −0.3% | −1.2% |
| Opus, AAC | opus-aac (2) | 14 | 420,605 | 409,684 | −0.1% | −0.1% | −0.3% | −0.3% | −0.3% |
| FLAC | flac | 7 | 1,366,259 | 1,347,972 | +0.1% | −0.1% | −0.3% | −0.3% | −0.3% |
| FLAC | flac (2) | 13 | 1,017,006 | 963,642 | +1.4% | +1.0% | −0.1% | −0.1% | −1.0% |
| Ogg Vorbis | ogg | 6 | 1,272,937 | 1,246,910 | +0.7% | −0.1% | same | same | same |
| Ogg Vorbis | ogg (2) | 7 | 1,532,117 | 1,501,914 | +0.9% | −0.1% | −0.1% | −0.1% | −0.1% |

</details>

<details>
<summary><b>Office files, PDF, mail</b>, 10 kinds: 13% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/office-files-pdf-mail-dark.svg">
  <img alt="Office files, PDF, mail. The table below has the numbers." src="images/kinds/office-files-pdf-mail-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| PDF | pdf | 4 | 2,416,992 | 1,644,216 | +3.7% | +2.0% | −28.5% | −33.9% | −40.7% |
| PDF | pdf (2) | 11 | 2,227,448 | 1,944,179 | +0.9% | +0.4% | −41.6% | −44.9% | −47.9% |
| Word, Excel, PowerPoint | office-xml | 7 | 2,222,543 | 1,952,969 | +2.3% | +2.1% | −31.6% | −40.1% | −45.5% |
| Word, Excel, PowerPoint | office-xml (2) | 14 | 2,123,340 | 1,770,157 | +3.2% | +3.5% | −37.6% | −44.8% | −50.7% |
| Spreadsheets | spreadsheets | 5 | 741,835 | 328,899 | +11.3% | +5.9% | −35.1% | −42.2% | −61.6% |
| Spreadsheets | spreadsheets (2) | 3 | 1,531,394 | 1,316,971 | +4.0% | +2.5% | +0.8% | −82.0% | −83.5% |
| RTF | rtf | 13 | 1,251,155 | 93,916 | +42.7% | +49.4% | −14.1% | −14.4% | −29.4% |
| RTF | rtf (2) | 5 | 2,058,660 | 261,547 | +25.1% | +22.4% | −13.8% | −13.8% | −18.6% |
| Manuals of Unix | manuals | 38 | 1,288,644 | 175,529 | +23.9% | −3.4% | −8.3% | −8.5% | −25.6% |
| Manuals of Unix | manuals (2) | 40 | 954,649 | 87,110 | +30.6% | +3.9% | −4.1% | −4.6% | −30.2% |
| Mail | mail | 40 | 899,033 | 147,810 | +22.6% | +2.4% | −2.3% | −2.7% | −10.6% |
| Mail | mail (2) | 2 | 1,132,978 | 170,736 | +19.8% | +13.2% | −5.0% | −5.2% | −17.3% |
| OneNote | onenote | 4 | 3,737,344 | 2,587,428 | +8.9% | +1.5% | −2.4% | −20.8% | −21.9% |
| OneNote | onenote (2) | 1 | 292,674 | 289,931 | +1.3% | −0.1% | same | same | −0.2% |
| Windows help (.chm) | help-files | 11 | 1,230,713 | 1,088,328 | +0.2% | +0.5% | same | same | same |
| Windows help (.chm) | help-files (2) | 10 | 1,243,358 | 1,151,929 | −0.2% | +0.2% | −0.1% | −0.1% | −0.1% |
| Office up to 2003 (.doc, .xls) | word-old | 7 | 1,367,040 | 463,341 | +7.7% | +18.3% | −3.1% | −3.4% | −3.9% |
| Office up to 2003 (.doc, .xls) | word-old (2) | 2 | 122,668 | 26,845 | +30.2% | +20.0% | +3.3% | +2.8% | −15.1% |
| PostScript, EPS | postscript | 11 | 92,430 | 16,138 | +27.8% | +6.7% | +0.5% | same | −25.4% |
| PostScript, EPS | postscript (2) | 5 | 11,535 | 2,670 | +7.3% | +2.0% | −0.3% | −0.8% | −16.7% |

</details>

<details>
<summary><b>Databases, science, maps</b>, 16 kinds: 10% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/databases-science-maps-dark.svg">
  <img alt="Databases, science, maps. The table below has the numbers." src="images/kinds/databases-science-maps-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Elevation | elevation | 2 | 1,279,110 | 539,353 | +26.0% | −27.3% | −53.9% | −53.9% | −53.9% |
| Elevation | elevation (2) | 3 | 1,518,898 | 510,336 | +30.1% | −18.0% | −34.5% | −35.5% | −37.2% |
| Fields of numbers (.fits, .mat) | float-fields | 24 | 2,197,917 | 1,210,913 | +37.0% | −22.5% | −32.5% | −31.6% | −31.6% |
| Fields of numbers (.fits, .mat) | float-fields (2) | 15 | 55,083 | 6,346 | +10.9% | −0.9% | −1.9% | −1.7% | −8.6% |
| NumPy | numpy | 7 | 1,243,132 | 373,466 | +14.2% | +10.1% | −9.1% | −11.3% | −11.3% |
| NumPy | numpy (2) | 12 | 875,719 | 558,109 | +5.8% | +4.4% | −21.4% | −21.3% | −26.1% |
| OpenStreetMap | maps-osm | 2 | 1,526,624 | 684,706 | +5.5% | +2.0% | −10.1% | −12.1% | −23.4% |
| OpenStreetMap | maps-osm (2) | 3 | 1,528,470 | 677,275 | +5.4% | +1.7% | −10.4% | −10.4% | −21.6% |
| Sequencing | sequencing | 5 | 1,314,606 | 155,559 | +30.0% | +15.4% | −4.3% | −4.3% | −21.1% |
| Sequencing | sequencing (2) | 3 | 1,279,552 | 348,044 | +13.7% | +5.0% | −14.7% | −14.7% | −29.6% |
| Neural networks (ONNX) | neural-onnx | 6 | 5,644,250 | 4,881,157 | +1.3% | +0.8% | −7.2% | −7.2% | −7.4% |
| Neural networks (ONNX) | neural-onnx (2) | 7 | 4,683,384 | 3,463,113 | +2.2% | +2.4% | −5.9% | −5.7% | −5.9% |
| Files called .bin | bin-of-any-kind | 18 | 4,206,540 | 2,027,957 | +8.8% | +2.1% | −4.7% | −5.1% | −8.2% |
| Files called .bin | bin-of-any-kind (2) | 19 | 5,397,565 | 3,263,263 | +3.6% | −2.9% | −7.7% | −7.7% | −8.5% |
| HDF5 | hdf5 | 2 | 2,104,981 | 1,019,799 | same | same | −1.3% | −1.3% | −1.7% |
| HDF5 | hdf5 (2) | 2 | 2,220,132 | 1,851,401 | +0.8% | −0.2% | −10.6% | −10.6% | −10.6% |
| Neural networks, others | neural-others | 5 | 2,133,549 | 1,960,377 | +0.8% | −0.5% | −7.8% | −7.7% | −7.8% |
| Neural networks, others | neural-others (2) | 1 | 37,094 | 10,906 | +10.8% | −1.8% | −3.8% | −3.8% | −13.1% |
| Maps (shapefiles) | maps-shapes | 3 | 1,900,000 | 381,712 | +41.4% | +2.4% | −12.0% | −12.2% | −21.4% |
| Maps (shapefiles) | maps-shapes (2) | 3 | 2,087,042 | 436,634 | +49.9% | +58.0% | +3.6% | −0.1% | −2.7% |
| Parquet | parquet | 2 | 1,987,973 | 1,320,870 | +18.7% | +20.1% | −4.0% | −4.2% | −9.4% |
| Parquet | parquet (2) | 3 | 1,152,652 | 832,163 | +5.9% | +3.5% | −2.6% | −2.6% | −8.1% |
| Files called .dat | dat-of-any-kind | 11 | 4,340,260 | 830,825 | +23.8% | +18.4% | −3.1% | −3.8% | −19.2% |
| Files called .dat | dat-of-any-kind (2) | 33 | 4,397,609 | 1,309,950 | +12.2% | +2.5% | −2.2% | −4.4% | −8.6% |
| Genomes | genomes | 4 | 1,654,622 | 364,292 | +19.7% | +18.2% | +2.3% | +0.6% | −13.7% |
| Genomes | genomes (2) | 3 | 1,407,971 | 304,873 | +24.3% | +7.6% | −4.7% | −4.2% | −18.8% |
| SQLite, large tables | sqlite-made | 1 | 2,453,504 | 591,206 | +34.3% | +29.6% | +0.1% | −1.0% | −23.0% |
| SQLite, large tables | sqlite-made (2) | 1 | 2,519,040 | 396,308 | +45.6% | +54.9% | −2.4% | −4.0% | −29.7% |
| SQLite, of programs | sqlite | 2 | 2,415,616 | 261,383 | +38.5% | +31.9% | −1.1% | −2.4% | −37.0% |
| Recorded network traffic | network-captures | 3 | 1,353,449 | 1,265,300 | −0.3% | −1.0% | −0.6% | −0.6% | −0.6% |
| Recorded network traffic | network-captures (2) | 2 | 499,910 | 468,863 | −0.1% | −0.8% | −0.3% | −0.3% | −0.3% |

</details>

<details>
<summary><b>Games and 3D</b>, 13 kinds: 9% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/games-and-3d-dark.svg">
  <img alt="Games and 3D. The table below has the numbers." src="images/kinds/games-and-3d-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| FBX | fbx | 8 | 2,516,592 | 2,264,037 | +2.7% | +1.8% | −30.5% | −30.8% | −35.6% |
| FBX | fbx (2) | 12 | 1,280,474 | 366,358 | +10.6% | +9.7% | −41.7% | −42.0% | −49.2% |
| Old games, models and maps | old-models-maps | 40 | 793,597 | 52,451 | +23.7% | +13.3% | −37.3% | −37.4% | −44.6% |
| Old games, models and maps | old-models-maps (2) | 4 | 151,622 | 12,858 | +33.6% | +1.4% | −6.2% | −6.3% | −30.1% |
| Unreal, assets | unreal-assets | 37 | 3,603,680 | 1,427,117 | +12.2% | +8.9% | −3.2% | −6.5% | −10.9% |
| Unreal, assets | unreal-assets (2) | 14 | 3,356,531 | 1,860,973 | +4.2% | +3.1% | −19.4% | −24.7% | −28.4% |
| Data of games (.pak) | game-paks | 6 | 2,266,093 | 1,557,782 | +6.3% | +4.2% | −19.4% | −19.9% | −29.1% |
| Data of games (.pak) | game-paks (2) | 5 | 2,126,389 | 1,403,783 | +6.5% | +4.5% | −2.9% | −3.0% | −6.2% |
| Materials (MaterialX, OSL) | materials | 37 | 739,980 | 49,054 | +50.7% | +2.8% | −12.8% | −13.2% | −40.5% |
| Materials (MaterialX, OSL) | materials (2) | 8 | 63,063 | 7,427 | +29.5% | +4.9% | −5.7% | −5.7% | −26.2% |
| Effects | effects | 40 | 324,662 | 22,101 | +39.1% | +8.3% | −4.8% | −5.4% | −15.0% |
| Effects | effects (2) | 37 | 271,023 | 18,072 | +34.2% | +8.2% | −7.7% | −7.9% | −15.6% |
| Unreal, maps | unreal-maps | 14 | 1,246,085 | 192,939 | +22.4% | +23.9% | −0.1% | −1.1% | −7.4% |
| Unreal, maps | unreal-maps (2) | 3 | 1,541,408 | 785,635 | +13.0% | +2.3% | −4.1% | −4.1% | −7.6% |
| Unity | unity-assets | 5 | 1,301,084 | 156,120 | +42.2% | +34.7% | −2.5% | −2.7% | −20.5% |
| Unity | unity-assets (2) | 2 | 2,097,152 | 490,000 | +27.0% | +22.0% | −0.4% | −0.7% | −19.6% |
| Trackmania | trackmania | 22 | 1,247,584 | 1,157,654 | +1.2% | +3.3% | −1.2% | −3.3% | −3.9% |
| Trackmania | trackmania (2) | 25 | 1,292,031 | 1,214,785 | +1.6% | +3.3% | −0.9% | −4.5% | −6.6% |
| Textures (DDS) | dds | 15 | 3,205,400 | 1,282,355 | +29.1% | +8.5% | −3.4% | −3.1% | −12.5% |
| Textures (DDS) | dds (2) | 11 | 2,347,592 | 77,884 | +35.6% | +20.6% | +1.4% | +0.5% | −7.6% |
| Meshes (STL, PLY, glTF) | meshes | 40 | 281,132 | 88,148 | +7.8% | +4.5% | +0.3% | +0.3% | −3.9% |
| Blender | blender | 6 | 1,515,765 | 1,360,802 | +2.0% | +0.9% | +0.7% | +0.7% | +0.7% |
| Blender | blender (2) | 5 | 2,500,658 | 2,352,619 | +2.7% | +0.9% | +0.9% | +0.9% | +0.9% |
| Levels of games | game-levels | 7 | 2,202,920 | 544,715 | +34.6% | +30.2% | +1.2% | +1.0% | −11.7% |
| Levels of games | game-levels (2) | 7 | 2,511,200 | 741,525 | +34.1% | +26.8% | +0.6% | −0.1% | −11.3% |

</details>

<details>
<summary><b>Windows and Linux programs</b>, 16 kinds: 8% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/windows-and-linux-programs-dark.svg">
  <img alt="Windows and Linux programs. The table below has the numbers." src="images/kinds/windows-and-linux-programs-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Extensions for Python | python-extensions | 10 | 1,291,256 | 329,992 | +28.1% | −6.1% | −30.1% | −30.3% | −37.4% |
| Extensions for Python | python-extensions (2) | 9 | 1,474,064 | 450,979 | +27.6% | −2.9% | −19.6% | −19.7% | −27.5% |
| Firmware (.efi) | firmware-efi | 1 | 3,422,368 | 1,505,115 | +24.6% | −10.3% | −20.3% | −21.2% | −28.0% |
| Windows drivers | drivers | 10 | 1,246,712 | 462,450 | +26.3% | −5.3% | −17.8% | −17.9% | −25.3% |
| Windows drivers | drivers (2) | 5 | 1,490,656 | 391,650 | +42.7% | −3.5% | −14.5% | −14.6% | −21.8% |
| Windows libraries, 64 bits | dll-x64 | 8 | 3,155,000 | 949,081 | +40.9% | +0.5% | −14.8% | −15.3% | −23.9% |
| Windows libraries, 64 bits | dll-x64 (2) | 10 | 3,720,961 | 1,292,954 | +33.6% | −0.9% | −13.8% | −14.1% | −21.3% |
| Extensions for Node.js | node-extensions | 9 | 1,497,528 | 362,356 | +25.7% | +16.7% | −17.4% | −17.6% | −22.5% |
| Extensions for Node.js | node-extensions (2) | 7 | 1,817,432 | 551,460 | +35.8% | +14.7% | −9.1% | −9.4% | −19.3% |
| Windows libraries, 32 bits | dll-x86 | 8 | 2,230,592 | 780,199 | +38.4% | +4.7% | −10.5% | −10.6% | −16.8% |
| Windows libraries, 32 bits | dll-x86 (2) | 7 | 2,345,064 | 783,465 | +34.8% | +4.2% | −14.9% | −15.9% | −24.4% |
| Windows programs (.exe) | exe | 6 | 2,114,576 | 712,680 | +35.1% | +7.1% | −12.2% | −14.5% | −20.9% |
| Windows programs (.exe) | exe (2) | 7 | 2,254,840 | 694,579 | +37.4% | +11.9% | −13.2% | −13.8% | −20.5% |
| Linux libraries, 64 bits | so-x64 | 14 | 1,258,096 | 231,083 | +42.4% | +20.5% | −9.4% | −9.9% | −23.5% |
| Linux libraries, 64 bits | so-x64 (2) | 7 | 1,242,008 | 290,257 | +42.5% | +9.2% | −11.4% | −11.7% | −25.4% |
| Linux libraries, 32 bits | so-x86 | 5 | 1,320,223 | 276,835 | +45.9% | +16.4% | −7.0% | −7.2% | −19.9% |
| Linux libraries, 32 bits | so-x86 (2) | 15 | 1,343,308 | 347,482 | +32.3% | +36.7% | −2.6% | −3.0% | −12.3% |
| Static libraries | static-libraries | 13 | 1,421,174 | 208,642 | +31.0% | +24.3% | +0.3% | +0.2% | −13.2% |
| Static libraries | static-libraries (2) | 12 | 1,299,358 | 89,101 | +43.1% | +37.2% | −2.5% | −1.8% | −31.9% |
| .NET libraries | dll-dotnet | 13 | 2,106,048 | 596,277 | +30.6% | +25.5% | same | −0.5% | −15.8% |
| .NET libraries | dll-dotnet (2) | 8 | 2,354,104 | 459,580 | +36.3% | +36.2% | −0.9% | −0.5% | −21.8% |
| Type libraries (.winmd) | type-libraries | 30 | 1,539,464 | 364,090 | +39.0% | +30.0% | −0.6% | −0.5% | −14.8% |
| Type libraries (.winmd) | type-libraries (2) | 17 | 1,480,544 | 277,189 | +36.2% | +26.0% | +0.7% | +0.4% | −16.7% |
| Debug symbols (.pdb) | debug-symbols | 16 | 2,195,756 | 510,497 | +37.8% | +29.9% | +1.0% | +0.2% | −11.1% |
| Debug symbols (.pdb) | debug-symbols (2) | 11 | 2,120,044 | 587,077 | +18.1% | +15.0% | −0.1% | −0.2% | −6.9% |
| Resources of programs | resources | 40 | 627,664 | 68,209 | +39.2% | +9.6% | +2.2% | +2.1% | −19.2% |
| Resources of programs | resources (2) | 9 | 1,315,916 | 281,091 | +32.5% | +37.8% | +0.4% | −0.2% | −16.8% |
| Object files, Linux | elf-objects (2) | 8 | 20,944 | 3,553 | +21.4% | +13.8% | +5.5% | +5.5% | +0.2% |
| Object files, Windows | coff-objects | 7 | 1,281,505 | 193,218 | +32.6% | +31.3% | +7.2% | +6.6% | −13.3% |
| Object files, Windows | coff-objects (2) | 26 | 1,347,696 | 273,455 | +32.2% | +27.9% | +5.4% | +5.1% | −17.2% |

</details>

<details>
<summary><b>Photographs and pictures</b>, 15 kinds: 7% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/photographs-and-pictures-dark.svg">
  <img alt="Photographs and pictures. The table below has the numbers." src="images/kinds/photographs-and-pictures-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| GIF | gif | 40 | 1,098,916 | 982,210 | +2.8% | +2.5% | −21.4% | −28.8% | −36.0% |
| GIF | gif (2) | 11 | 1,263,708 | 1,109,398 | +2.4% | +1.7% | −30.9% | −32.0% | −41.0% |
| Drawings (EMF, WMF) | metafiles | 33 | 344,870 | 122,200 | +49.1% | −15.1% | −14.4% | −14.4% | −24.9% |
| Drawings (EMF, WMF) | metafiles (2) | 24 | 237,946 | 92,425 | +54.3% | −15.3% | −15.4% | −15.5% | −24.6% |
| PNG | png | 40 | 1,716,128 | 1,575,226 | +3.3% | +0.5% | −10.3% | −22.9% | −33.3% |
| PNG | png (2) | 24 | 2,402,548 | 2,367,270 | +0.6% | +0.2% | −18.1% | −23.9% | −28.8% |
| Icons | icons | 20 | 1,242,543 | 315,525 | +15.6% | +14.7% | −11.4% | −18.6% | −33.5% |
| Icons | icons (2) | 18 | 1,265,475 | 286,786 | +17.6% | +15.4% | −10.5% | −12.4% | −26.2% |
| BMP | bmp | 40 | 1,660,158 | 140,837 | +41.5% | +7.7% | −1.4% | −1.5% | −9.7% |
| BMP | bmp (2) | 19 | 2,195,382 | 711,983 | +42.5% | +4.4% | −16.3% | −12.6% | −24.3% |
| Colour tables | colour-tables | 8 | 1,996,409 | 703,412 | +11.8% | +9.3% | −0.7% | −1.9% | −3.9% |
| Colour tables | colour-tables (2) | 8 | 1,255,894 | 356,127 | +34.1% | +13.8% | −10.6% | −10.6% | −13.8% |
| HDR, EXR | hdr-exr | 9 | 1,323,557 | 1,140,047 | +2.2% | +2.0% | −1.7% | −2.5% | −4.3% |
| HDR, EXR | hdr-exr (2) | 1 | 1,463,672 | 917,563 | +25.2% | +14.1% | −9.6% | −9.6% | −14.7% |
| JPEG | jpeg | 12 | 2,344,180 | 2,302,120 | +0.6% | −0.2% | −3.6% | −22.9% | −23.4% |
| JPEG | jpeg (2) | 12 | 2,520,006 | 2,080,427 | +4.9% | −2.3% | −4.7% | −22.6% | −23.9% |
| PCX, SGI | pcx-sgi | 5 | 1,233,351 | 69,968 | +23.0% | +15.8% | −1.2% | −1.1% | −14.4% |
| PCX, SGI | pcx-sgi (2) | 5 | 1,866,790 | 951,175 | +21.4% | +10.8% | −6.4% | −9.5% | −14.8% |
| Camera RAW | camera-raw | 4 | 14,856,441 | 11,410,172 | +9.2% | −2.9% | −5.0% | −13.5% | −14.0% |
| Camera RAW | camera-raw (2) | 4 | 11,808,228 | 11,028,381 | +2.3% | −2.1% | −2.2% | −4.8% | −4.9% |
| TGA | tga | 40 | 2,087,389 | 190,503 | +59.4% | +24.5% | −4.5% | −4.9% | −17.7% |
| TGA | tga (2) | 21 | 2,144,904 | 545,199 | +35.2% | +14.7% | −0.4% | −3.7% | −15.6% |
| TIFF | tiff | 13 | 2,213,902 | 263,246 | +17.8% | +17.1% | +0.5% | same | −11.4% |
| TIFF | tiff (2) | 9 | 4,225,122 | 1,266,151 | +18.5% | +11.8% | −3.8% | −4.6% | −12.5% |
| PPM, PGM | ppm | 2 | 245,790 | 54,346 | +40.5% | +33.7% | −1.1% | −1.2% | −15.0% |
| JPEG 2000 | jpeg-2000 | 40 | 1,062,004 | 865,947 | +0.5% | −0.3% | −0.2% | +1.6% | +1.6% |
| JPEG 2000 | jpeg-2000 (2) | 33 | 925,246 | 817,752 | −0.1% | +0.1% | −0.1% | −0.1% | −0.1% |
| WebP | webp | 23 | 2,094,264 | 2,022,935 | same | +0.7% | same | −0.1% | −0.1% |
| WebP | webp (2) | 13 | 1,233,214 | 1,227,372 | same | −0.1% | −0.1% | −0.1% | −0.1% |

</details>

<details>
<summary><b>Other text (JSON, XML, logs)</b>, 24 kinds: 7% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/other-text-json-xml-logs-dark.svg">
  <img alt="Other text (JSON, XML, logs). The table below has the numbers." src="images/kinds/other-text-json-xml-logs-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Base64, hexadecimal | base64-hex | 6 | 1,425,112 | 409,376 | +22.9% | +16.9% | −26.6% | −26.8% | −35.4% |
| Base64, hexadecimal | base64-hex (2) | 4 | 1,341,978 | 506,576 | +15.4% | +11.2% | −34.8% | −34.7% | −40.3% |
| XAML, RESX | resx-xaml | 40 | 469,625 | 46,236 | +21.5% | −1.8% | −6.0% | −6.3% | −22.0% |
| XAML, RESX | resx-xaml (2) | 40 | 514,259 | 172,193 | +6.9% | +0.2% | −41.5% | −41.5% | −52.2% |
| Certificates, signatures | certificates | 5 | 1,287,647 | 434,975 | +9.6% | +55.9% | −12.7% | −12.8% | −13.1% |
| Certificates, signatures | certificates (2) | 33 | 146,029 | 74,527 | +6.6% | +2.0% | −8.3% | −8.3% | −12.4% |
| XML | xml | 16 | 1,230,078 | 85,731 | +37.2% | +1.1% | −13.7% | −14.0% | −32.7% |
| XML | xml (2) | 39 | 1,241,591 | 148,512 | +26.7% | +3.8% | −3.5% | −3.7% | −21.7% |
| Drawings (SVG) | svg | 40 | 559,972 | 167,890 | +25.0% | +5.6% | −4.6% | −4.8% | −20.7% |
| Drawings (SVG) | svg (2) | 23 | 1,316,720 | 241,838 | +16.7% | +16.4% | −11.0% | −12.6% | −25.0% |
| Windows policies (ADMX) | policies | 40 | 1,178,557 | 119,913 | +30.5% | +2.1% | −6.0% | −6.4% | −21.4% |
| Windows policies (ADMX) | policies (2) | 40 | 708,899 | 44,273 | +42.2% | +1.2% | −8.0% | −8.2% | −31.6% |
| reStructuredText, AsciiDoc | rst-adoc | 40 | 369,715 | 71,920 | +25.4% | −3.1% | −7.9% | −8.3% | −19.5% |
| reStructuredText, AsciiDoc | rst-adoc (2) | 40 | 209,024 | 54,584 | +18.0% | −3.8% | −6.0% | −6.4% | −16.3% |
| Protocol buffers, text | protobuf-text | 40 | 338,457 | 65,530 | +21.7% | −2.3% | −6.8% | −7.2% | −20.3% |
| XML schemas | schemas | 30 | 1,234,870 | 80,798 | +34.3% | +7.9% | −7.9% | −7.9% | −31.9% |
| XML schemas | schemas (2) | 40 | 780,098 | 47,802 | +38.9% | +7.7% | −5.5% | −6.0% | −29.7% |
| Logs of servers | server-logs | 4 | 1,598,013 | 111,873 | +36.5% | +13.2% | −7.5% | −7.8% | −35.0% |
| Logs of servers | server-logs (2) | 4 | 1,691,495 | 128,894 | +33.1% | +16.3% | −4.4% | −4.7% | −35.4% |
| Markdown | markdown | 40 | 502,021 | 137,831 | +17.5% | −3.8% | −6.6% | −7.0% | −16.0% |
| Markdown | markdown (2) | 40 | 254,012 | 67,037 | +17.4% | −1.2% | −3.8% | −4.1% | −15.2% |
| Text in UTF-16 | text-utf-16 | 23 | 1,762,594 | 145,387 | +53.9% | +17.5% | −4.9% | −5.4% | −15.7% |
| Text in UTF-16 | text-utf-16 (2) | 12 | 1,372,008 | 135,915 | +51.6% | +11.6% | −5.4% | −5.6% | −27.8% |
| YAML | yaml | 40 | 668,320 | 88,058 | +34.9% | +5.9% | −4.7% | −5.2% | −20.7% |
| YAML | yaml (2) | 40 | 802,726 | 70,039 | +37.9% | +10.2% | −4.7% | −5.1% | −28.1% |
| Translations (.po) | translations-po | 18 | 522,525 | 56,738 | +41.1% | +15.7% | −4.7% | −5.0% | −21.1% |
| Translations (.po) | translations-po (2) | 3 | 92,626 | 18,889 | +21.9% | +3.0% | −2.2% | −2.5% | −15.3% |
| Other languages, UTF-8 | text-foreign-utf-8 | 12 | 191,538 | 37,337 | +31.5% | +5.4% | −1.7% | −2.0% | −20.9% |
| Other languages, UTF-8 | text-foreign-utf-8 (2) | 12 | 516,139 | 93,224 | +30.1% | +6.1% | −4.7% | −4.7% | −28.7% |
| Logs of programs | logs | 8 | 1,317,762 | 64,771 | +48.6% | +32.5% | −11.9% | −11.7% | −53.0% |
| Logs of programs | logs (2) | 8 | 1,809,430 | 119,697 | +67.8% | +44.8% | +7.2% | +5.0% | −33.0% |
| Plain text | plain-text | 27 | 1,291,157 | 227,487 | +24.1% | +3.0% | −2.6% | −3.0% | −16.1% |
| Plain text | plain-text (2) | 25 | 1,272,632 | 217,837 | +35.5% | +22.6% | −2.6% | −2.9% | −21.2% |
| Settings (INI, INF) | ini-inf | 40 | 566,440 | 95,383 | +25.0% | −0.5% | −4.6% | −4.9% | −18.2% |
| Settings (INI, INF) | ini-inf (2) | 40 | 1,184,058 | 193,672 | +26.0% | +6.8% | +0.2% | −0.1% | −18.3% |
| 3D scenes (USD) | usd | 5 | 77,556 | 15,857 | +17.1% | +1.7% | −1.8% | −2.1% | −15.7% |
| JSON | json | 35 | 1,319,083 | 196,756 | +26.6% | +5.1% | −1.5% | −1.7% | −19.2% |
| JSON | json (2) | 35 | 1,231,389 | 179,771 | +25.8% | +10.2% | −0.6% | −1.0% | −15.7% |
| TOML, lock files | toml-lock | 40 | 358,044 | 59,600 | +20.5% | −0.7% | −3.6% | −3.9% | −20.1% |
| TOML, lock files | toml-lock (2) | 30 | 308,498 | 39,059 | +19.0% | +2.4% | +3.1% | +3.1% | −12.0% |
| Other languages, old encodings | text-old-encodings | 12 | 184,885 | 36,905 | +30.3% | +5.4% | −1.0% | −1.4% | −19.0% |
| Other languages, old encodings | text-old-encodings (2) | 12 | 541,303 | 93,201 | +32.7% | +13.0% | +0.5% | +0.5% | −22.8% |
| LaTeX | latex | 5 | 689,115 | 676,086 | +1.0% | −0.4% | −0.4% | −0.4% | −0.4% |
| LaTeX | latex (2) | 5 | 776,539 | 671,192 | +3.4% | +2.3% | +0.1% | +0.1% | −2.0% |
| CSV, TSV | csv | 29 | 1,239,697 | 344,203 | +23.8% | +12.7% | +5.4% | +4.9% | −8.4% |
| CSV, TSV | csv (2) | 33 | 1,239,563 | 195,781 | +35.7% | +9.0% | −2.4% | −2.8% | −27.4% |

</details>

<details>
<summary><b>Source code</b>, 30 kinds: 4% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/source-code-dark.svg">
  <img alt="Source code. The table below has the numbers." src="images/kinds/source-code-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Fortran | fortran | 4 | 709,902 | 16,091 | +54.0% | +39.6% | −13.1% | −13.1% | −47.0% |
| CSS, SCSS | css | 40 | 1,160,816 | 162,000 | +33.7% | −1.0% | −9.4% | −9.8% | −30.0% |
| CSS, SCSS | css (2) | 40 | 928,675 | 173,179 | +20.0% | +2.8% | −10.6% | −10.9% | −24.9% |
| Shaders | shaders | 40 | 702,931 | 213,886 | +12.1% | +0.4% | −17.3% | −21.1% | −31.0% |
| Shaders | shaders (2) | 32 | 246,540 | 35,139 | +31.0% | +7.9% | −1.6% | −2.0% | −20.7% |
| HTML | html | 27 | 1,241,477 | 221,975 | +25.4% | +0.1% | −5.7% | −6.1% | −19.6% |
| HTML | html (2) | 30 | 1,324,086 | 243,797 | +21.7% | +5.0% | −10.2% | −10.5% | −24.7% |
| Visual Basic | basic | 30 | 913,122 | 106,646 | +26.6% | +3.2% | −4.4% | −4.9% | −23.5% |
| Visual Basic | basic (2) | 18 | 452,605 | 63,737 | +26.2% | −2.7% | −6.0% | −6.1% | −9.6% |
| C++, headers | cpp-headers | 40 | 1,123,520 | 169,820 | +32.8% | +4.1% | −5.0% | −5.5% | −23.7% |
| C++, headers | cpp-headers (2) | 32 | 1,323,031 | 76,224 | +39.0% | +10.4% | −4.9% | −5.2% | −26.5% |
| Shell, PowerShell, batch files | shell | 40 | 447,500 | 124,907 | +18.8% | +2.4% | −7.1% | −7.4% | −16.6% |
| Shell, PowerShell, batch files | shell (2) | 40 | 432,772 | 91,420 | +20.2% | +1.1% | −2.7% | −2.9% | −14.8% |
| Python | python | 40 | 503,770 | 105,656 | +24.5% | −0.2% | −5.6% | −5.9% | −21.4% |
| Python | python (2) | 40 | 512,450 | 103,674 | +23.3% | +1.8% | −3.6% | −4.1% | −18.7% |
| Source maps (.map) | source-maps | 12 | 1,289,895 | 172,624 | +36.9% | +21.8% | −1.7% | −2.3% | −20.5% |
| Source maps (.map) | source-maps (2) | 40 | 264,097 | 46,011 | +30.1% | +6.8% | −7.0% | −7.0% | −20.0% |
| Interfaces (IDL, GIR) | interface-lists | 14 | 1,285,811 | 170,119 | +26.4% | +13.9% | −8.5% | −8.5% | −25.7% |
| Interfaces (IDL, GIR) | interface-lists (2) | 40 | 631,889 | 69,768 | +22.5% | +9.7% | +0.2% | +0.2% | −16.6% |
| CMake, make | cmake-make | 40 | 283,811 | 60,986 | +21.3% | −2.4% | −7.2% | −7.6% | −20.2% |
| CMake, make | cmake-make (2) | 24 | 241,311 | 100,206 | +9.5% | −0.2% | −1.1% | −1.2% | −5.8% |
| Rust | rust | 40 | 638,199 | 108,536 | +26.4% | +1.9% | −4.8% | −5.2% | −22.2% |
| Rust | rust (2) | 40 | 489,755 | 89,588 | +27.8% | +3.1% | −3.5% | −3.9% | −22.1% |
| Scripts for Vim, Emacs | editor-scripts | 40 | 1,103,165 | 167,712 | +28.4% | +3.5% | −4.7% | −5.2% | −22.5% |
| Scripts for Vim, Emacs | editor-scripts (2) | 40 | 1,214,010 | 166,713 | +31.7% | +4.1% | −3.6% | −4.0% | −23.7% |
| Java | java | 40 | 531,012 | 86,591 | +27.5% | +4.7% | −4.9% | −4.9% | −22.5% |
| Java | java (2) | 40 | 519,398 | 83,743 | +27.7% | +5.1% | −3.0% | −3.5% | −21.9% |
| JavaScript | javascript | 28 | 1,736,890 | 433,852 | +22.7% | +18.8% | −4.7% | −5.1% | −19.8% |
| JavaScript | javascript (2) | 29 | 1,244,078 | 283,138 | +24.4% | +7.1% | −2.1% | −2.4% | −14.1% |
| SQL | sql | 26 | 723,331 | 36,695 | +39.1% | +9.8% | −5.8% | −6.1% | −28.8% |
| SQL | sql (2) | 16 | 113,856 | 11,423 | +28.5% | +8.4% | −0.8% | −0.9% | −20.3% |
| C, headers | c-headers | 40 | 942,567 | 125,600 | +31.2% | +4.2% | −4.3% | −4.7% | −25.1% |
| C, headers | c-headers (2) | 40 | 265,946 | 47,360 | +23.8% | +3.4% | −2.1% | −2.4% | −19.7% |
| C | c | 40 | 805,197 | 133,750 | +26.7% | +3.7% | −4.1% | −4.5% | −22.1% |
| C | c (2) | 40 | 349,145 | 64,046 | +32.7% | +4.2% | −2.0% | −2.4% | −24.6% |
| Perl | perl | 40 | 656,884 | 139,022 | +26.9% | +4.8% | −2.7% | −3.1% | −21.1% |
| Perl | perl (2) | 32 | 1,364,188 | 148,229 | +44.9% | +16.1% | −3.1% | −3.6% | −24.4% |
| Go | go | 40 | 385,575 | 95,644 | +21.1% | +2.1% | −3.1% | −3.5% | −18.1% |
| Go | go (2) | 40 | 437,603 | 89,990 | +23.3% | +3.2% | −2.2% | −2.5% | −18.1% |
| Tcl, Lua | tcl-lua | 40 | 818,576 | 173,025 | +24.6% | −0.2% | −6.0% | −6.4% | −21.5% |
| Tcl, Lua | tcl-lua (2) | 35 | 239,480 | 40,964 | +25.8% | +4.0% | +1.4% | +0.9% | −15.8% |
| TypeScript | typescript | 40 | 311,994 | 54,257 | +22.4% | +2.1% | −3.6% | −4.1% | −20.6% |
| TypeScript | typescript (2) | 4 | 45,813 | 11,546 | +13.8% | +2.6% | −1.0% | −0.9% | −16.2% |
| C++ | cpp | 40 | 577,240 | 105,059 | +24.1% | +4.4% | −2.8% | −3.2% | −21.1% |
| C++ | cpp (2) | 40 | 428,305 | 61,517 | +24.7% | +6.4% | −1.1% | −1.4% | −19.2% |
| Assembler | assembler | 40 | 530,512 | 71,070 | +33.5% | +13.1% | +2.0% | +1.6% | −22.9% |
| Assembler | assembler (2) | 29 | 1,346,016 | 85,553 | +58.3% | +33.1% | −4.4% | −4.8% | −28.0% |
| QML | qml | 40 | 144,932 | 12,182 | +37.6% | +17.6% | +0.5% | +0.5% | −18.2% |
| QML | qml (2) | 40 | 205,378 | 28,517 | +29.9% | +5.3% | −2.8% | −3.4% | −19.6% |
| Kotlin, Swift, Gradle | kotlin-swift | 33 | 177,900 | 39,255 | +20.5% | +2.9% | −2.4% | −2.8% | −17.7% |
| Kotlin, Swift, Gradle | kotlin-swift (2) | 8 | 50,281 | 12,047 | +14.2% | +3.9% | +0.1% | −0.2% | −15.1% |
| CUDA, OpenCL | gpu-code | 40 | 558,790 | 67,627 | +29.5% | +4.9% | −3.8% | −4.1% | −22.7% |
| CUDA, OpenCL | gpu-code (2) | 13 | 295,689 | 35,413 | +31.3% | +6.7% | +2.1% | +1.8% | −19.1% |
| C# | csharp | 40 | 595,573 | 86,390 | +27.7% | +7.8% | −2.1% | −2.5% | −23.8% |
| C# | csharp (2) | 40 | 152,778 | 28,727 | +22.0% | +8.3% | +0.7% | +0.3% | −17.7% |
| Project files of Visual Studio | build-files | 40 | 335,592 | 35,669 | +16.8% | −0.9% | −1.7% | −2.0% | −18.2% |
| Project files of Visual Studio | build-files (2) | 40 | 992,975 | 100,012 | +25.3% | +10.6% | +0.4% | +0.1% | −21.3% |
| Templates for code | templates | 40 | 210,729 | 18,153 | +24.8% | +8.5% | +0.6% | +0.3% | −15.0% |
| Templates for code | templates (2) | 40 | 106,563 | 14,971 | +22.7% | +6.2% | +0.6% | +0.3% | −13.1% |

</details>

<details>
<summary><b>Programs for ARM, Java, web</b>, 14 kinds: 2% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/programs-for-arm-java-web-dark.svg">
  <img alt="Programs for ARM, Java, web. The table below has the numbers." src="images/kinds/programs-for-arm-java-web-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Java modules | java-modules | 2 | 2,097,152 | 458,493 | +38.2% | +25.3% | +2.1% | +2.4% | −15.9% |
| Java modules | java-modules (2) | 9 | 1,231,734 | 1,069,079 | same | +0.7% | −44.4% | −45.2% | −56.0% |
| macOS libraries | dylib | 14 | 2,911,608 | 739,457 | +31.4% | +15.9% | −3.3% | −4.1% | −14.1% |
| macOS libraries | dylib (2) | 4 | 2,569,080 | 869,781 | +24.5% | −3.9% | −16.7% | −17.1% | −28.1% |
| Linux libraries, ARM, 32 bits | so-arm32 | 39 | 1,243,096 | 319,262 | +27.5% | +11.1% | −1.1% | −1.3% | −10.8% |
| Linux libraries, ARM, 32 bits | so-arm32 (2) | 11 | 2,672,700 | 1,009,471 | +26.0% | +33.5% | −0.7% | −1.0% | −5.9% |
| LLVM bitcode | llvm-bitcode | 2 | 626,216 | 143,056 | +21.8% | +22.8% | −0.6% | −0.9% | −9.3% |
| LLVM bitcode | llvm-bitcode (2) | 4 | 1,524,384 | 311,565 | +19.2% | +59.1% | −1.0% | −1.3% | −5.2% |
| Windows libraries, ARM64 | dll-arm64 | 8 | 1,530,600 | 342,314 | +43.4% | +30.7% | +1.8% | +1.3% | −11.8% |
| Windows libraries, ARM64 | dll-arm64 (2) | 2 | 406,472 | 94,851 | +34.5% | +17.6% | −2.7% | −5.9% | −17.2% |
| Rust libraries | rust-libraries | 20 | 1,249,067 | 364,902 | +28.4% | +21.8% | −0.9% | −1.1% | −16.7% |
| Rust libraries | rust-libraries (2) | 14 | 1,374,061 | 415,666 | +26.1% | +23.6% | +0.3% | +0.1% | −7.9% |
| Linux libraries, RISC-V | so-riscv | 2 | 1,897,336 | 713,912 | +45.0% | +53.6% | +2.0% | −0.2% | −0.2% |
| Linux libraries, RISC-V | so-riscv (2) | 9 | 694,744 | 103,071 | +33.0% | +27.9% | −2.4% | −2.7% | −16.9% |
| Catalogues of Windows (.cat) | signatures | 22 | 1,279,283 | 292,110 | +6.5% | +26.5% | +0.6% | +0.3% | −2.0% |
| Catalogues of Windows (.cat) | signatures (2) | 13 | 1,369,268 | 420,701 | +6.1% | +12.2% | +0.5% | +0.6% | −4.8% |
| Linux libraries, ARM64 | so-arm64 | 7 | 2,250,176 | 453,600 | +51.8% | +31.9% | +0.9% | +0.3% | −14.8% |
| Linux libraries, ARM64 | so-arm64 (2) | 11 | 3,139,680 | 798,199 | +44.3% | +33.7% | +0.8% | +0.5% | −10.3% |
| Python bytecode | python-bytecode (2) | 40 | 761,626 | 202,479 | +27.4% | +12.3% | +1.9% | +1.4% | −23.2% |
| ROMs, firmware | roms | 3 | 1,644,444 | 536,224 | +33.4% | +31.0% | +3.8% | +3.4% | −6.0% |
| ROMs, firmware | roms (2) | 4 | 771,584 | 533,587 | +1.4% | +1.5% | +0.2% | +0.2% | −0.4% |
| Java classes | java-classes | 178 | 1,239,391 | 281,464 | +35.7% | +34.8% | +2.7% | +2.4% | −18.4% |
| Java classes | java-classes (2) | 200 | 1,223,164 | 325,507 | +34.8% | +16.9% | +2.7% | +2.2% | −23.1% |
| Android programs (.dex) | android-dex | 4 | 418,128 | 59,749 | +57.7% | +44.9% | +3.6% | +3.5% | −27.5% |
| Android programs (.dex) | android-dex (2) | 1 | 5,024 | 2,535 | +16.1% | +2.7% | +2.5% | +2.2% | −11.1% |
| WebAssembly | webassembly | 10 | 2,873,588 | 787,181 | +34.3% | +34.8% | +7.7% | +7.0% | −7.3% |
| WebAssembly | webassembly (2) | 7 | 2,174,321 | 501,272 | +31.6% | +27.5% | +2.5% | +1.6% | −16.5% |

</details>

<details>
<summary><b>Fonts and translations</b>, 13 kinds: 1% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/fonts-and-translations-dark.svg">
  <img alt="Fonts and translations. The table below has the numbers." src="images/kinds/fonts-and-translations-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Translations of Windows (.mui) | translations-mui | 26 | 1,240,784 | 293,781 | +21.9% | +12.9% | −7.0% | −9.8% | −18.8% |
| Translations of Windows (.mui) | translations-mui (2) | 13 | 1,460,184 | 659,664 | +8.9% | +8.4% | −14.9% | −14.8% | −25.5% |
| For the web (.woff) | woff | 28 | 1,293,996 | 1,288,934 | −0.1% | +0.1% | −3.7% | −3.8% | −5.2% |
| For the web (.woff) | woff (2) | 36 | 1,591,237 | 1,578,153 | −0.1% | +0.1% | −6.5% | −6.6% | −8.6% |
| Language models of Windows | language-models | 6 | 1,326,593 | 430,237 | +33.9% | +32.5% | −2.9% | −3.3% | −12.6% |
| Language models of Windows | language-models (2) | 2 | 2,397,184 | 1,550,591 | +26.6% | +14.8% | −2.1% | −2.5% | −7.7% |
| Language tables (ICU, NLS) | locale-tables | 3 | 1,873,178 | 361,709 | +82.5% | +77.2% | −0.8% | −0.1% | −16.1% |
| Language tables (ICU, NLS) | locale-tables (2) | 18 | 1,379,876 | 315,185 | +52.3% | +50.6% | −3.7% | −3.8% | −14.5% |
| Font metrics (.afm) | font-metrics | 40 | 648,922 | 84,341 | +65.5% | +26.5% | −1.9% | −2.1% | −32.8% |
| Time zones | time-zones | 7 | 265,850 | 35,115 | +28.8% | +6.3% | +0.8% | +0.4% | −26.5% |
| Time zones | time-zones (2) | 1 | 4,218 | 1,871 | +1.3% | −4.5% | −3.4% | −3.1% | −17.7% |
| Bitmap fonts | bitmap-fonts | 40 | 1,023,139 | 178,948 | +35.2% | +10.8% | same | −0.7% | −8.0% |
| Bitmap fonts | bitmap-fonts (2) | 9 | 154,544 | 70,687 | +17.5% | +3.2% | +0.7% | +0.3% | −9.3% |
| Collections (.ttc) | ttc | 2 | 2,097,152 | 916,512 | +16.6% | +13.8% | +0.5% | +0.1% | −6.9% |
| Collections (.ttc) | ttc (2) | 2 | 2,097,152 | 1,070,419 | +13.9% | +13.3% | +0.3% | −1.4% | −5.9% |
| OpenType (.otf) | otf | 10 | 1,230,396 | 481,466 | +21.6% | +27.0% | +0.4% | +0.3% | −8.8% |
| OpenType (.otf) | otf (2) | 2 | 1,439,732 | 982,547 | +15.3% | +11.7% | +0.4% | −0.2% | −12.3% |
| TrueType (.ttf) | ttf | 17 | 1,228,936 | 524,106 | +18.8% | +22.1% | +1.1% | +0.8% | −6.3% |
| TrueType (.ttf) | ttf (2) | 7 | 1,268,523 | 580,716 | +17.6% | +15.3% | +1.1% | +0.7% | −7.8% |
| Dictionaries for spelling | dictionaries | 19 | 2,120,243 | 685,291 | +36.8% | +23.9% | +2.3% | +2.0% | −25.7% |
| Dictionaries for spelling | dictionaries (2) | 11 | 1,236,057 | 709,853 | +9.5% | +10.9% | +0.5% | −3.9% | −12.4% |
| Translations (.mo) | translations-mo | 11 | 1,355,172 | 294,307 | +37.0% | +29.5% | −0.1% | −0.6% | −9.9% |
| Translations (.mo) | translations-mo (2) | 8 | 1,364,771 | 352,069 | +37.6% | +32.5% | +3.9% | +2.9% | −9.7% |
| Translations of Qt (.qm) | translations-qm | 10 | 1,361,519 | 214,107 | +31.1% | +63.5% | +0.9% | −0.1% | −15.9% |
| Translations of Qt (.qm) | translations-qm (2) | 18 | 1,237,198 | 184,883 | +31.7% | +48.3% | +11.5% | −0.6% | −18.2% |

</details>

<details>
<summary><b>Video</b>, 6 kinds: 5% larger than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/video-dark.svg">
  <img alt="Video. The table below has the numbers." src="images/kinds/video-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| AVI | avi | 7 | 1,365,268 | 1,234,282 | +2.5% | +0.8% | −1.3% | −1.3% | −1.3% |
| AVI | avi (2) | 2 | 2,097,152 | 1,994,884 | +3.9% | +0.9% | −3.1% | −3.1% | −3.1% |
| For editing (MJPEG, MPEG-2) | edited-video | 5 | 2,403,132 | 1,416,130 | +4.5% | +4.2% | −0.3% | −25.0% | −25.0% |
| For editing (MJPEG, MPEG-2) | edited-video (2) | 6 | 1,829,683 | 1,519,441 | +1.4% | +2.0% | −0.6% | −16.5% | −16.5% |
| MP4, MOV | mp4 | 10 | 1,319,064 | 1,235,579 | +0.1% | −0.1% | same | −0.1% | −0.1% |
| MP4, MOV | mp4 (2) | 2 | 2,097,152 | 2,082,439 | −0.6% | −0.6% | −0.6% | −0.6% | −0.6% |
| WebM, MKV | webm-mkv | 8 | 1,404,029 | 1,381,506 | +0.1% | −0.4% | −0.4% | −0.4% | −0.4% |
| WebM, MKV | webm-mkv (2) | 4 | 2,790,341 | 2,119,442 | +0.1% | −0.1% | same | same | same |
| Bink, USM | bik | 2 | 1,249,684 | 1,070,369 | +6.1% | +4.8% | +0.2% | same | same |
| Bink, USM | bik (2) | 7 | 1,329,883 | 1,116,096 | +5.8% | +4.3% | −0.2% | −0.4% | −0.4% |
| Not compressed (Y4M) | raw-video | 2 | 12,596,388 | 1,193,882 | +83.8% | +105.0% | +66.0% | +12.7% | +12.6% |
| Not compressed (Y4M) | raw-video (2) | 4 | 10,062,462 | 2,538,532 | +45.7% | +9.1% | +8.9% | −10.6% | −11.7% |

</details>

## 56 more kinds

107 folders with 145 MB in 642 files, collected on 29 December 2026 from the test data of other open-source projects. They are kept apart from the ones above, so that those stay comparable from version to version.

Balanced makes 80 of them smaller than 7-Zip Ultra, Maximum 83.

<details>
<summary><b>More office files, music, notes</b>, 10 kinds: 22% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/more-office-files-music-notes-dark.svg">
  <img alt="More office files, music, notes. The table below has the numbers." src="images/kinds/more-office-files-music-notes-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Music scores (MXL) | music-scores | 12 | 98,269 | 96,077 | −0.4% | same | −66.6% | −66.6% | −70.5% |
| Music scores (MXL) | music-scores (2) | 12 | 1,599,808 | 1,576,888 | +1.2% | +0.4% | −30.9% | −74.7% | −76.1% |
| Music as text | music-xml-krn | 2 | 1,598,150 | 24,378 | +54.6% | +8.4% | −58.8% | −58.8% | −63.1% |
| Music as text | music-xml-krn (2) | 12 | 222,054 | 53,118 | +22.7% | +7.3% | −3.3% | −3.3% | −23.4% |
| OpenDocument | opendocument | 2 | 826,681 | 230,099 | +4.7% | +4.1% | −54.4% | −55.5% | −61.2% |
| OpenDocument | opendocument (2) | 3 | 1,048,251 | 979,980 | +3.3% | +2.4% | −9.6% | −54.4% | −60.3% |
| PowerPoint up to 2003 | powerpoint-old | 3 | 1,598,976 | 1,175,397 | +2.2% | +1.4% | −28.4% | −37.4% | −40.8% |
| PowerPoint up to 2003 | powerpoint-old (2) | 2 | 1,459,200 | 1,047,838 | +3.4% | +2.8% | −27.4% | −29.1% | −29.9% |
| Jupyter notebooks | notebooks | 4 | 1,599,259 | 1,043,552 | +1.0% | +0.8% | −29.1% | −37.6% | −48.3% |
| Jupyter notebooks | notebooks (2) | 7 | 1,598,650 | 168,953 | +9.9% | +22.3% | −9.4% | −12.4% | −23.6% |
| Outlook messages (.msg) | outlook-letters | 12 | 772,185 | 175,585 | +13.8% | +14.4% | −7.7% | −11.7% | −19.1% |
| Outlook messages (.msg) | outlook-letters (2) | 1 | 23,040 | 5,817 | +13.6% | +3.0% | −12.2% | −11.9% | −20.7% |
| Visio, Publisher | visio-publisher | 9 | 1,420,800 | 655,402 | +8.9% | +8.8% | −5.8% | −7.0% | −10.8% |
| Visio, Publisher | visio-publisher (2) | 3 | 583,907 | 157,044 | +7.9% | +6.7% | −7.7% | −8.4% | −15.9% |
| Subtitles | subtitles | 7 | 1,258,305 | 233,075 | +17.2% | +16.2% | −0.2% | −0.5% | −7.4% |
| Subtitles | subtitles (2) | 1 | 4,803 | 1,956 | +14.0% | −3.2% | −7.7% | −7.7% | −27.4% |
| Excel up to 2003 | excel-old | 3 | 1,597,953 | 123,100 | +103.5% | +77.2% | +3.8% | +2.5% | −53.9% |
| Excel up to 2003 | excel-old (2) | 5 | 1,058,554 | 28,804 | +108.6% | +48.2% | −11.2% | −11.3% | −34.6% |
| Calendars and contacts | calendars-contacts | 12 | 76,067 | 5,357 | +17.8% | +2.4% | −1.0% | −1.6% | −18.6% |
| Calendars and contacts | calendars-contacts (2) | 3 | 5,947 | 2,459 | +1.0% | −1.7% | −1.2% | −1.5% | −10.2% |

</details>

<details>
<summary><b>Databases and system files</b>, 9 kinds: 9% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/databases-and-system-files-dark.svg">
  <img alt="Databases and system files. The table below has the numbers." src="images/kinds/databases-and-system-files-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Git packs | git-packs | 12 | 1,392,362 | 948,508 | +0.3% | +0.9% | −18.3% | −18.5% | −22.3% |
| Git packs | git-packs (2) | 8 | 982,870 | 754,404 | +5.3% | +3.0% | −43.9% | −44.0% | −47.6% |
| Minecraft worlds | minecraft | 2 | 122,880 | 54,367 | +1.6% | +0.4% | −22.2% | −22.9% | −31.1% |
| Windows databases (ESE) | windows-databases | 1 | 1,000,000 | 128,962 | +41.7% | +26.6% | −7.0% | −7.2% | −29.3% |
| Windows databases (ESE) | windows-databases (2) | 1 | 1,000,000 | 85,390 | +53.7% | +43.4% | −1.8% | −1.1% | −31.7% |
| Firmware (Intel HEX) | firmware-hex | 12 | 31,964 | 2,620 | +23.7% | +5.2% | −9.7% | −9.5% | −12.9% |
| Firmware (Intel HEX) | firmware-hex (2) | 4 | 880,292 | 199,333 | +45.3% | +21.2% | +2.2% | +2.0% | −17.9% |
| Outlook mailboxes (.pst) | outlook-pst | 2 | 542,720 | 35,633 | +21.9% | +22.4% | −2.2% | −2.3% | −8.2% |
| Access | access | 3 | 1,589,248 | 32,439 | +23.4% | +42.1% | −2.0% | −3.4% | −10.4% |
| Windows registry | registry-hives | 4 | 1,208,352 | 127,528 | +29.8% | +20.3% | +0.9% | +0.3% | −13.4% |
| Windows registry | registry-hives (2) | 1 | 786,432 | 104,682 | +40.8% | +30.7% | −2.6% | −2.8% | −18.4% |
| Windows event logs | event-logs | 7 | 1,536,000 | 96,749 | +40.2% | +42.1% | −0.4% | −0.9% | −6.5% |
| Crash dumps (.dmp) | crash-dumps | 5 | 220,969 | 24,900 | +19.8% | +6.9% | +1.3% | +1.3% | −8.7% |

</details>

<details>
<summary><b>More science and maps</b>, 18 kinds: 8% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/more-science-and-maps-dark.svg">
  <img alt="More science and maps. The table below has the numbers." src="images/kinds/more-science-and-maps-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| MATLAB | matlab | 10 | 38,932 | 27,148 | +2.5% | +1.1% | −9.9% | −10.3% | −13.3% |
| MATLAB | matlab (2) | 4 | 20,023 | 11,961 | +5.5% | +1.3% | −70.3% | −70.4% | −72.8% |
| Laser scans (LAS) | point-clouds | 4 | 1,587,962 | 256,403 | +68.9% | −22.3% | −22.7% | −22.7% | −22.8% |
| Laser scans (LAS) | point-clouds (2) | 5 | 1,599,776 | 484,163 | +48.2% | −27.3% | −28.1% | −28.1% | −32.6% |
| Brain scans (NIfTI) | nifti | 6 | 1,578,982 | 1,566,120 | +0.2% | same | −3.4% | −42.6% | −47.9% |
| Brain scans (NIfTI) | nifti (2) | 9 | 818,944 | 771,727 | +1.4% | +1.1% | −19.1% | −18.8% | −22.0% |
| Astronomy (FITS) | fits | 12 | 665,280 | 256,761 | +12.6% | +12.3% | −19.8% | −22.4% | −28.3% |
| Astronomy (FITS) | fits (2) | 6 | 561,600 | 286,665 | +8.7% | +8.0% | −2.2% | −3.3% | −7.2% |
| Weather (GRIB) | grib | 12 | 1,255,663 | 678,642 | +11.9% | −1.8% | −10.1% | −10.2% | −18.8% |
| Weather (GRIB) | grib (2) | 4 | 1,597,452 | 755,285 | +12.8% | −4.2% | −6.2% | −6.2% | −8.8% |
| GeoJSON | geojson | 4 | 1,598,718 | 341,064 | +51.5% | +29.8% | −5.5% | −6.6% | −19.1% |
| GeoJSON | geojson (2) | 4 | 1,525,147 | 221,247 | +40.7% | +23.4% | −8.1% | −8.3% | −34.7% |
| NetCDF | netcdf | 1 | 885,546 | 846,116 | −0.1% | +0.1% | +7.3% | −12.9% | −17.6% |
| NetCDF | netcdf (2) | 3 | 1,598,117 | 895,551 | +25.3% | −14.2% | −14.7% | −12.8% | −17.4% |
| SPSS | spss | 4 | 11,231 | 2,991 | +21.7% | +3.1% | +1.5% | +1.6% | −11.8% |
| SPSS | spss (2) | 1 | 27,895 | 660 | −2.7% | −8.5% | −9.7% | −10.0% | −17.0% |
| Apache ORC | orc | 4 | 1,226,641 | 356,852 | +9.2% | +8.0% | −3.5% | −3.5% | −6.8% |
| Apache ORC | orc (2) | 5 | 207,599 | 148,561 | +10.7% | +0.6% | −2.6% | −2.6% | −6.6% |
| GPS tracks (GPX, KML) | gpx-kml | 12 | 310,461 | 23,431 | +55.1% | +13.1% | −1.3% | −1.6% | −27.1% |
| GPS tracks (GPX, KML) | gpx-kml (2) | 10 | 1,503,030 | 76,839 | +79.4% | +33.0% | −4.3% | −4.2% | −31.8% |
| R | r-data | 11 | 700,981 | 695,573 | +0.7% | +0.3% | −4.4% | −4.5% | −5.0% |
| R | r-data (2) | 2 | 79,756 | 79,971 | −0.1% | −0.5% | −0.2% | −0.2% | −0.2% |
| Stata | stata | 12 | 88,144 | 11,298 | +19.5% | −1.4% | −4.8% | −5.1% | −17.3% |
| Stata | stata (2) | 3 | 11,372 | 2,428 | +15.3% | +3.0% | +1.4% | +1.3% | −15.4% |
| Molecules (PDB, SDF) | molecules | 6 | 1,596,831 | 251,621 | +73.8% | +36.7% | −0.7% | −4.2% | −38.5% |
| Molecules (PDB, SDF) | molecules (2) | 11 | 512,589 | 61,841 | +63.2% | +10.5% | same | +0.5% | −32.5% |
| TensorFlow Lite | neural-tflite | 4 | 1,572,166 | 1,160,701 | +1.3% | +4.5% | same | +0.1% | −0.8% |
| TensorFlow Lite | neural-tflite (2) | 12 | 1,131,920 | 850,580 | +2.3% | +3.4% | −0.3% | same | same |
| Laser scans, packed (LAZ) | point-clouds-packed | 5 | 1,589,653 | 1,588,314 | +0.2% | same | same | same | same |
| Laser scans, packed (LAZ) | point-clouds-packed (2) | 9 | 1,173,702 | 1,124,157 | +0.2% | same | same | same | same |
| Apache Arrow | arrow | 12 | 1,309,918 | 215,450 | +8.2% | +4.0% | −0.9% | −1.0% | −2.5% |
| Apache Arrow | arrow (2) | 12 | 84,966 | 16,566 | +8.6% | +3.1% | +1.1% | +0.7% | −1.8% |
| SAS | sas | 7 | 1,597,808 | 69,043 | +29.5% | +26.9% | +2.1% | +1.7% | −20.7% |
| SAS | sas (2) | 3 | 265,904 | 15,849 | +30.4% | +27.5% | −0.9% | −1.2% | −24.8% |
| Apache Avro | avro | 12 | 11,646 | 2,845 | +10.4% | +4.2% | +2.3% | +2.5% | −4.4% |
| Apache Avro | avro (2) | 3 | 23,939 | 13,805 | +17.4% | +4.6% | +3.1% | +2.9% | −12.5% |

</details>

<details>
<summary><b>3D models and CAD</b>, 8 kinds: 8% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/3d-models-and-cad-dark.svg">
  <img alt="3D models and CAD. The table below has the numbers." src="images/kinds/3d-models-and-cad-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 3D printing (3MF) | models-3mf | 6 | 607,530 | 561,126 | +2.5% | +0.6% | −35.4% | −35.9% | −48.0% |
| 3D printing (3MF) | models-3mf (2) | 7 | 580,971 | 574,494 | +1.2% | +0.5% | −24.2% | −24.8% | −32.2% |
| CAD models (STEP) | cad-step | 6 | 1,148,853 | 124,458 | +47.6% | +25.0% | −17.8% | −17.9% | −46.2% |
| CAD models (STEP) | cad-step (2) | 1 | 18,322 | 2,740 | +27.3% | +5.0% | −1.3% | −0.8% | −32.0% |
| PLY, OFF, OBJ | models-off-ply | 10 | 1,591,067 | 246,370 | +57.9% | +10.5% | −11.5% | −11.4% | −22.8% |
| PLY, OFF, OBJ | models-off-ply (2) | 3 | 1,591,936 | 418,994 | +32.2% | +20.0% | +1.3% | +3.2% | −22.0% |
| AutoCAD drawings (DXF) | cad-dxf | 3 | 1,599,307 | 119,746 | +59.8% | +16.0% | −8.5% | −9.9% | −38.8% |
| AutoCAD drawings (DXF) | cad-dxf (2) | 12 | 1,599,678 | 59,488 | +54.5% | +26.4% | −0.9% | −2.0% | −29.7% |
| G-code for 3D printers | gcode | 2 | 1,310,093 | 245,663 | +54.5% | +22.2% | −8.8% | −9.0% | −26.3% |
| G-code for 3D printers | gcode (2) | 2 | 3,310 | 984 | −0.6% | −7.0% | −0.5% | −0.9% | −12.0% |
| Circuit boards (Gerber) | gerber | 12 | 1,318,779 | 186,216 | +56.7% | +30.0% | −0.4% | −2.3% | −30.1% |
| Circuit boards (Gerber) | gerber (2) | 5 | 133,552 | 17,268 | +64.9% | +25.7% | −2.1% | −2.6% | −28.7% |
| STL | models-stl | 10 | 1,599,819 | 227,860 | +63.6% | +58.1% | +0.4% | −0.9% | −18.5% |
| STL | models-stl (2) | 6 | 711,852 | 95,944 | +37.2% | +23.5% | −2.3% | −2.0% | −21.1% |
| glTF, binary (GLB) | models-glb | 4 | 1,599,832 | 167,780 | +34.9% | +28.2% | −1.0% | −12.4% | −23.5% |
| glTF, binary (GLB) | models-glb (2) | 3 | 1,589,348 | 1,472,123 | +1.7% | +0.8% | −0.6% | −6.8% | −6.8% |

</details>

<details>
<summary><b>More programs</b>, 5 kinds: 7% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/more-programs-dark.svg">
  <img alt="More programs. The table below has the numbers." src="images/kinds/more-programs-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Flash (SWF) | swf | 9 | 355,625 | 248,781 | +2.2% | +0.4% | −20.3% | −20.7% | −37.1% |
| Flash (SWF) | swf (2) | 9 | 1,599,717 | 1,385,610 | +3.4% | +2.4% | −4.5% | −5.1% | −10.7% |
| Shaders for Vulkan (SPIR-V) | spir-v | 12 | 97,940 | 19,157 | +60.2% | +8.7% | +1.8% | +2.0% | −16.2% |
| Shaders for Vulkan (SPIR-V) | spir-v (2) | 6 | 140,704 | 12,727 | +157.6% | +2.9% | −23.2% | −21.3% | −48.6% |
| Whole Linux programs, 64 bits | programs-linux-x64 | 1 | 14,343,008 | 3,999,616 | +27.5% | +6.7% | −8.3% | −15.4% | −23.3% |
| Whole Linux programs, 64 bits | programs-linux-x64 (2) | 2 | 10,937,736 | 2,817,383 | +34.8% | +5.0% | −7.7% | −16.7% | −25.4% |
| Verilog, VHDL | verilog-vhdl | 12 | 175,433 | 24,731 | +31.9% | +3.4% | −4.2% | −4.7% | −28.7% |
| Verilog, VHDL | verilog-vhdl (2) | 12 | 583,271 | 74,287 | +35.8% | +6.4% | −4.3% | −4.9% | −29.5% |
| Whole Linux programs, ARM64 | programs-linux-arm64 | 1 | 14,091,720 | 3,855,966 | +33.1% | +19.8% | +2.1% | −6.9% | −16.8% |
| Whole Linux programs, ARM64 | programs-linux-arm64 (2) | 2 | 10,120,104 | 2,500,078 | +43.7% | +27.0% | +6.9% | −6.2% | −17.0% |

</details>

<details>
<summary><b>More pictures</b>, 6 kinds: 3% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/more-pictures-dark.svg">
  <img alt="More pictures. The table below has the numbers." src="images/kinds/more-pictures-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Medical pictures (DICOM) | dicom | 8 | 1,599,556 | 392,101 | +30.6% | +2.2% | −8.9% | −9.0% | −15.8% |
| Medical pictures (DICOM) | dicom (2) | 5 | 1,599,952 | 413,198 | +22.4% | −12.3% | −15.1% | −12.0% | −16.2% |
| Photoshop | psd | 6 | 1,594,532 | 439,976 | +30.6% | +20.2% | −4.5% | −7.0% | −13.1% |
| Photoshop | psd (2) | 2 | 958,386 | 163,449 | +22.7% | +60.8% | −1.4% | −1.4% | −1.4% |
| Textures (KTX2) | ktx2 | 4 | 1,409,756 | 1,410,096 | +0.2% | same | same | same | same |
| Textures (KTX2) | ktx2 (2) | 7 | 869,976 | 722,154 | +5.7% | +3.0% | −1.4% | −1.5% | −1.5% |
| AVIF | avif | 12 | 1,531,786 | 771,094 | +0.8% | +16.5% | same | same | −0.1% |
| AVIF | avif (2) | 7 | 1,599,618 | 1,599,794 | +0.3% | same | same | same | same |
| HEIC | heic | 4 | 1,599,796 | 1,572,428 | +0.2% | +0.1% | same | +0.1% | +0.1% |
| HEIC | heic (2) | 2 | 894,995 | 890,974 | same | −0.1% | same | same | same |
| JPEG XL | jpeg-xl | 4 | 1,595,446 | 1,594,828 | +0.2% | same | same | same | −0.1% |
| JPEG XL | jpeg-xl (2) | 2 | 4,897 | 2,257 | +4.0% | −0.1% | +1.6% | +1.6% | −6.6% |

</details>

## 80 more kinds

158 folders with 233 MB in 867 files, collected on 30 December 2026 from open-source projects, public libraries and download pages. They are kept apart from the ones above, so that those stay comparable from version to version.

Balanced makes 125 of them smaller than 7-Zip Ultra, Maximum 129.

<details>
<summary><b>More databases</b>, 8 kinds: 19% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/more-databases-dark.svg">
  <img alt="More databases. The table below has the numbers." src="images/kinds/more-databases-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Search indexes (Lucene) | search-indexes | 12 | 225,872 | 179,628 | +1.0% | +0.6% | −76.8% | −76.8% | −77.1% |
| Search indexes (Lucene) | search-indexes (2) | 11 | 197,032 | 155,985 | +0.6% | +0.5% | −80.7% | −80.7% | −81.2% |
| MySQL | mysql-ibd | 4 | 2,195,456 | 168,871 | +33.5% | +130.2% | −12.4% | −12.9% | −19.0% |
| MySQL | mysql-ibd (2) | 5 | 2,195,456 | 129,027 | +137.2% | +159.0% | −7.8% | +4.0% | −57.8% |
| LevelDB, of browsers | leveldb | 4 | 1,520,608 | 102,247 | +77.7% | +26.9% | −17.9% | −17.6% | −64.4% |
| LevelDB, of browsers | leveldb (2) | 1 | 1,065,807 | 30,303 | +59.9% | +41.1% | +3.8% | +3.9% | −26.7% |
| dBase | dbase | 5 | 2,199,447 | 121,848 | +30.9% | +32.6% | −6.3% | −6.4% | −24.3% |
| dBase | dbase (2) | 3 | 1,927,874 | 67,406 | +48.5% | +55.1% | −1.2% | −3.7% | −6.6% |
| MongoDB (BSON) | bson | 11 | 16,794 | 5,601 | +10.7% | +0.6% | +0.2% | +0.3% | −8.1% |
| MongoDB (BSON) | bson (2) | 5 | 20,488 | 2,735 | +16.6% | −4.8% | −5.5% | −5.7% | −17.1% |
| DuckDB | duckdb | 7 | 2,183,168 | 538,074 | +0.1% | +0.1% | same | same | same |
| DuckDB | duckdb (2) | 10 | 1,962,625 | 273,837 | −0.3% | −0.2% | −0.2% | −0.1% | −0.1% |
| Redis | redis | 10 | 336,676 | 129,470 | +25.6% | +13.3% | +12.5% | +12.6% | +8.4% |
| Redis | redis (2) | 1 | 1,060 | 912 | −3.2% | −4.5% | −2.3% | −1.9% | −9.1% |
| PostgreSQL dumps | postgres-dumps | 1 | 7,508,866 | 7,196,541 | +4.3% | +4.3% | +12.0% | +18.3% | +18.0% |
| PostgreSQL dumps | postgres-dumps (2) | 1 | 4,903,550 | 4,881,970 | +0.5% | +0.4% | +0.4% | +2.7% | +2.1% |

</details>

<details>
<summary><b>Drawings with layers</b>, 5 kinds: 15% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/drawings-with-layers-dark.svg">
  <img alt="Drawings with layers. The table below has the numbers." src="images/kinds/drawings-with-layers-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Paint.NET | paint-net | 3 | 976,421 | 831,041 | +4.7% | +3.5% | −59.1% | −64.1% | −67.6% |
| Paint.NET | paint-net (2) | 1 | 20,104 | 13,937 | +9.3% | +0.6% | −1.4% | −30.4% | −41.6% |
| Krita | krita | 11 | 1,762,875 | 429,399 | +3.7% | +3.7% | −45.9% | −46.4% | −51.3% |
| Krita | krita (2) | 4 | 2,168,372 | 1,288,655 | +4.2% | +2.2% | −0.1% | −0.3% | −2.1% |
| Adobe Illustrator | illustrator | 2 | 303,304 | 252,889 | +2.0% | +2.5% | −4.6% | −4.6% | −8.1% |
| Adobe Illustrator | illustrator (2) | 3 | 1,526,496 | 1,065,215 | +1.0% | +1.2% | −0.9% | −0.9% | −1.8% |
| GIMP (XCF) | gimp | 12 | 333,471 | 77,041 | +16.6% | +3.1% | −4.5% | −4.5% | −15.4% |
| GIMP (XCF) | gimp (2) | 4 | 2,199,840 | 306,376 | +15.5% | +9.4% | −0.2% | −0.1% | −9.7% |
| Embroidery | embroidery | 8 | 60,514 | 28,643 | +26.0% | −5.3% | −2.0% | −2.0% | −18.5% |
| Embroidery | embroidery (2) | 3 | 39,867 | 29,470 | +26.0% | −5.5% | +1.4% | +1.3% | −10.4% |

</details>

<details>
<summary><b>More sound and video</b>, 9 kinds: 14% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/more-sound-and-video-dark.svg">
  <img alt="More sound and video. The table below has the numbers." src="images/kinds/more-sound-and-video-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Ableton, FL Studio, LMMS | music-projects | 5 | 2,198,555 | 1,079,350 | +10.0% | +8.1% | −26.4% | −64.7% | −76.9% |
| Ableton, FL Studio, LMMS | music-projects (2) | 12 | 994,663 | 649,034 | +3.6% | +2.1% | −70.0% | −70.3% | −77.7% |
| AIFF | aiff | 9 | 2,130,080 | 1,993,561 | +4.6% | −16.6% | −16.7% | −16.7% | −16.7% |
| AIFF | aiff (2) | 6 | 424,176 | 248,663 | +37.3% | −53.6% | −54.0% | −54.0% | −54.1% |
| MXF, ProRes, DV | video-studio | 2 | 2,082,360 | 339,587 | +19.4% | −7.3% | −8.9% | −11.7% | −17.5% |
| MXF, ProRes, DV | video-studio (2) | 3 | 1,639,191 | 594,754 | +6.5% | +0.2% | −2.5% | −2.6% | −5.3% |
| MPEG-TS, VOB | mpeg-ts | 3 | 1,551,676 | 1,183,450 | +2.3% | +0.7% | −0.8% | −1.0% | −2.6% |
| MPEG-TS, VOB | mpeg-ts (2) | 3 | 2,624,360 | 2,394,216 | +2.3% | +0.6% | −1.4% | −1.5% | −2.1% |
| AC-3, DTS, TrueHD | sound-cinema | 3 | 656,970 | 614,629 | +1.0% | +0.2% | −0.5% | −0.6% | −0.6% |
| AC-3, DTS, TrueHD | sound-cinema (2) | 2 | 1,301,176 | 1,202,769 | +0.2% | −0.3% | −0.7% | −0.5% | −0.9% |
| Core Audio (CAF) | caf | 6 | 835,455 | 24,570 | +6.6% | +8.0% | −0.9% | −5.0% | −6.5% |
| Core Audio (CAF) | caf (2) | 4 | 195,541 | 155,930 | +4.2% | same | +0.3% | +0.3% | −2.8% |
| WavPack, APE, ALS | sound-lossless | 3 | 2,197,152 | 2,197,548 | +0.1% | same | same | same | same |
| WavPack, APE, ALS | sound-lossless (2) | 3 | 2,913,882 | 2,911,747 | +0.1% | −0.3% | −0.3% | −0.3% | −0.3% |
| WMA | wma | 4 | 301,796 | 252,600 | +0.2% | +0.1% | −0.2% | −0.2% | −0.2% |
| WMA | wma (2) | 3 | 77,363 | 66,756 | same | −0.2% | −0.1% | −0.1% | −0.1% |
| FLV, VC-1 | flv-wmv | 2 | 1,671,739 | 1,556,417 | +0.1% | −0.1% | −0.1% | −0.1% | −0.1% |
| FLV, VC-1 | flv-wmv (2) | 2 | 1,037,385 | 1,037,546 | +0.3% | same | same | same | same |

</details>

<details>
<summary><b>More maps</b>, 3 kinds: 14% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/more-maps-dark.svg">
  <img alt="More maps. The table below has the numbers." src="images/kinds/more-maps-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| GeoTIFF | geotiff | 12 | 635,961 | 444,365 | +3.3% | −0.6% | −30.3% | −31.4% | −34.2% |
| GeoTIFF | geotiff (2) | 4 | 1,150,224 | 98,838 | +8.7% | +6.0% | −2.2% | −1.9% | −4.0% |
| Map tiles (MBTiles, PMTiles) | map-tiles | 7 | 2,199,319 | 1,945,908 | +2.6% | +1.8% | −20.8% | −22.6% | −34.8% |
| Map tiles (MBTiles, PMTiles) | map-tiles (2) | 12 | 746,050 | 437,599 | +12.4% | +10.6% | −2.2% | −2.3% | −13.0% |
| OpenStreetMap (PBF) | osm-pbf | 1 | 2,000,000 | 2,000,327 | same | same | −10.4% | −10.6% | −18.7% |
| OpenStreetMap (PBF) | osm-pbf (2) | 1 | 709,454 | 709,685 | +0.1% | same | −11.6% | −13.7% | −23.2% |

</details>

<details>
<summary><b>More packages and disks</b>, 6 kinds: 13% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/more-packages-and-disks-dark.svg">
  <img alt="More packages and disks. The table below has the numbers." src="images/kinds/more-packages-and-disks-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| AppImage | appimage | 1 | 1,500,000 | 1,482,982 | +1.2% | +0.6% | −49.1% | −49.7% | −57.0% |
| AppImage | appimage (2) | 1 | 1,500,000 | 1,500,140 | +0.1% | same | same | same | same |
| Android apps (APK) | android-apk | 4 | 2,370,495 | 1,865,915 | +3.0% | +2.9% | −20.8% | −21.6% | −35.0% |
| Android apps (APK) | android-apk (2) | 1 | 3,712,830 | 2,316,850 | +6.3% | +5.0% | −21.0% | −24.3% | −36.5% |
| Ruby gems, Alpine packages | gems-apk | 1 | 646,144 | 643,857 | +0.2% | −0.1% | −31.3% | −30.2% | −37.7% |
| Ruby gems, Alpine packages | gems-apk (2) | 3 | 2,448,706 | 2,442,292 | +0.4% | +0.1% | −5.7% | −5.8% | −7.6% |
| Virtual disks (QCOW2, VHDX, VMDK) | virtual-disks | 1 | 2,000,000 | 1,993,782 | same | −0.1% | same | same | same |
| Virtual disks (QCOW2, VHDX, VMDK) | virtual-disks (2) | 3 | 983,040 | 1,856 | +2.9% | +10.3% | −12.1% | −12.3% | −12.3% |
| DEB, RPM | deb-rpm | 5 | 1,347,048 | 1,306,960 | +0.5% | +0.8% | same | same | −0.1% |
| DEB, RPM | deb-rpm (2) | 5 | 1,325,396 | 1,290,330 | +0.4% | +0.3% | −0.2% | −0.2% | −0.5% |
| Router firmware (SquashFS) | squashfs | 1 | 1,500,000 | 1,500,299 | +0.1% | same | same | same | same |
| Router firmware (SquashFS) | squashfs (2) | 1 | 1,500,000 | 1,500,298 | +0.1% | same | same | same | same |

</details>

<details>
<summary><b>Measurements</b>, 13 kinds: 13% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/measurements-dark.svg">
  <img alt="Measurements. The table below has the numbers." src="images/kinds/measurements-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Genome tracks (bigWig) | bigwig | 9 | 131,916 | 10,818 | +1.2% | +1.0% | −22.0% | −22.0% | −25.5% |
| Genome tracks (bigWig) | bigwig (2) | 12 | 1,497,431 | 427,953 | +12.1% | +7.3% | −31.7% | −32.5% | −51.0% |
| Space physics (CDF) | cdf-space | 12 | 1,301,325 | 401,926 | +12.7% | +11.8% | −29.3% | −28.8% | −45.4% |
| Space physics (CDF) | cdf-space (2) | 3 | 262,733 | 120,665 | +13.4% | +9.6% | −22.6% | −22.6% | −38.8% |
| Mass spectrometry (mzML) | mass-spectra | 3 | 2,199,747 | 879,294 | +1.7% | +2.5% | −26.3% | −26.4% | −29.6% |
| Mass spectrometry (mzML) | mass-spectra (2) | 12 | 1,615,339 | 1,234,906 | +2.0% | +4.9% | −19.2% | −19.2% | −20.4% |
| Particle physics (ROOT) | root | 6 | 2,199,886 | 2,032,440 | +1.4% | −0.1% | −16.7% | −16.9% | −22.4% |
| Particle physics (ROOT) | root (2) | 12 | 932,199 | 175,507 | +14.9% | +7.1% | −25.9% | −20.0% | −24.8% |
| Flow cytometry (FCS) | flow-cytometry | 4 | 1,993,931 | 781,313 | +28.4% | −9.8% | −12.0% | −12.5% | −17.1% |
| Flow cytometry (FCS) | flow-cytometry (2) | 7 | 1,110,637 | 571,814 | +26.9% | −16.1% | −17.0% | −17.0% | −18.9% |
| Car logs (MDF4, BLF) | car-logs | 5 | 1,241,968 | 196,325 | +67.2% | +37.3% | −26.9% | −25.6% | −50.9% |
| Car logs (MDF4, BLF) | car-logs (2) | 12 | 144,079 | 9,975 | +46.5% | +25.8% | +0.9% | +0.9% | −30.7% |
| LabVIEW (TDMS) | tdms | 2 | 58,387 | 27,370 | +4.3% | −11.7% | −15.0% | −14.9% | −19.7% |
| LabVIEW (TDMS) | tdms (2) | 2 | 58,461 | 32,548 | +22.5% | −1.5% | −8.5% | −9.1% | −9.1% |
| Seismic data (SEG-Y) | seismic | 4 | 2,199,982 | 1,211,795 | +36.3% | −11.1% | −16.2% | −16.3% | −24.4% |
| Seismic data (SEG-Y) | seismic (2) | 12 | 369,179 | 146,951 | +8.8% | −1.0% | −0.7% | −0.8% | −4.9% |
| Brain waves (EDF) | brain-waves | 5 | 1,786,784 | 703,146 | +4.0% | +5.9% | +0.1% | −4.6% | −4.6% |
| Brain waves (EDF) | brain-waves (2) | 5 | 2,195,336 | 520,194 | +38.4% | +3.8% | −15.7% | −15.7% | −22.4% |
| Robots (ROS, MCAP) | robots | 12 | 1,512,317 | 434,582 | +17.2% | +21.6% | −5.4% | −6.0% | −9.3% |
| Robots (ROS, MCAP) | robots (2) | 12 | 912,052 | 72,671 | +69.7% | +60.8% | −5.5% | −5.0% | −34.9% |
| Drone logs | flight-logs | 2 | 1,408,368 | 469,365 | +15.0% | +11.2% | −5.2% | −4.9% | −17.6% |
| Drone logs | flight-logs (2) | 2 | 1,065,536 | 454,397 | +26.8% | +14.7% | −3.4% | −3.4% | −19.2% |
| Weather reports (BUFR) | bufr | 12 | 880,344 | 659,676 | +6.4% | +3.8% | −1.7% | −1.7% | −3.3% |
| Weather reports (BUFR) | bufr (2) | 12 | 1,971,134 | 543,208 | +19.9% | +15.5% | −0.9% | −1.1% | −11.9% |
| Genetic variants (VCF) | genetic-variants | 12 | 164,341 | 17,737 | +54.2% | +18.4% | +4.5% | +4.3% | −28.3% |
| Genetic variants (VCF) | genetic-variants (2) | 10 | 1,044,985 | 136,121 | +41.0% | +19.2% | −2.0% | −2.3% | −29.0% |

</details>

<details>
<summary><b>Buildings and machines</b>, 14 kinds: 10% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/buildings-and-machines-dark.svg">
  <img alt="Buildings and machines. The table below has the numbers." src="images/kinds/buildings-and-machines-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Revit | revit | 2 | 2,174,976 | 2,052,816 | +2.6% | +2.0% | −34.1% | −34.3% | −35.7% |
| Revit | revit (2) | 1 | 1,347,584 | 1,265,085 | +3.0% | +2.5% | −37.6% | −37.7% | −41.9% |
| Inventor | inventor | 7 | 2,195,968 | 1,859,147 | +3.0% | +4.2% | −27.6% | −27.9% | −33.4% |
| Inventor | inventor (2) | 5 | 2,145,280 | 1,893,521 | +2.4% | +3.1% | −15.4% | −15.9% | −20.5% |
| VTK | vtk | 7 | 2,199,784 | 841,441 | +13.2% | +6.4% | −25.5% | −25.8% | −32.6% |
| VTK | vtk (2) | 5 | 1,574,649 | 643,766 | +19.2% | +4.0% | −16.3% | −15.7% | −24.6% |
| 3D Studio (3DS) | models-3ds | 12 | 872,702 | 229,994 | +69.1% | −1.7% | −21.5% | −23.4% | −40.3% |
| 3D Studio (3DS) | models-3ds (2) | 2 | 379,521 | 139,161 | +39.1% | +26.7% | −6.7% | −6.9% | −21.1% |
| Rhino | rhino | 6 | 1,786,862 | 995,889 | +9.6% | +10.1% | −16.8% | −31.4% | −37.3% |
| Rhino | rhino (2) | 2 | 1,253,168 | 526,197 | +32.5% | +34.7% | −9.3% | −9.9% | −19.5% |
| SketchUp | sketchup | 1 | 28,285 | 9,894 | +10.7% | −0.1% | −8.7% | −12.9% | −25.3% |
| SketchUp | sketchup (2) | 1 | 69,413 | 26,075 | +9.0% | +7.5% | −8.6% | −13.4% | −26.2% |
| Alembic | alembic | 12 | 647,753 | 66,583 | +19.3% | +15.5% | −3.5% | −2.4% | −10.5% |
| Alembic | alembic (2) | 2 | 18,373 | 4,404 | +45.1% | −5.2% | −5.2% | −5.2% | −17.5% |
| COLLADA | collada | 7 | 2,198,721 | 126,125 | +67.9% | +34.0% | −1.6% | −2.9% | −25.7% |
| COLLADA | collada (2) | 2 | 2,144,267 | 619,130 | +34.2% | +13.0% | −6.9% | −7.4% | −13.9% |
| Buildings (IFC) | ifc | 6 | 2,198,131 | 251,460 | +77.5% | +41.8% | −3.2% | −2.7% | −47.4% |
| Buildings (IFC) | ifc (2) | 4 | 487,470 | 72,096 | +50.5% | +19.7% | −3.8% | −3.9% | −34.1% |
| Gaussian splats | gaussian-splats | 1 | 1,000,000 | 653,328 | +24.1% | −12.7% | −6.7% | −6.8% | −10.3% |
| Gaussian splats | gaussian-splats (2) | 1 | 268,154 | 256,897 | +1.2% | +4.5% | same | +4.5% | +4.5% |
| IGES | iges | 6 | 1,219,258 | 159,132 | +46.1% | +17.5% | −7.4% | −7.4% | −26.2% |
| IGES | iges (2) | 2 | 143,244 | 27,926 | +36.6% | +15.8% | +1.5% | +0.9% | −27.3% |
| Maya | maya | 8 | 2,198,137 | 143,261 | +34.8% | +32.6% | −3.1% | −4.5% | −20.5% |
| Maya | maya (2) | 2 | 471,122 | 55,333 | +31.5% | +18.2% | +1.4% | +1.2% | −16.7% |
| OpenVDB | openvdb | 1 | 2,000,000 | 879,139 | +48.4% | +76.0% | −1.2% | −2.1% | −2.1% |
| OpenVDB | openvdb (2) | 3 | 2,829,636 | 1,042,188 | +24.6% | +38.9% | +0.3% | −0.1% | −14.0% |
| AutoCAD (DWG) | dwg | 6 | 2,199,627 | 772,480 | +11.9% | +12.7% | −0.9% | −1.0% | −2.8% |
| AutoCAD (DWG) | dwg (2) | 6 | 1,758,512 | 377,559 | +5.7% | +7.5% | same | −0.1% | −0.1% |

</details>

<details>
<summary><b>E-books and older office files</b>, 6 kinds: 8% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/e-books-and-older-office-files-dark.svg">
  <img alt="E-books and older office files. The table below has the numbers." src="images/kinds/e-books-and-older-office-files-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| EPUB | epub | 9 | 5,871,110 | 5,193,429 | +0.8% | +0.9% | −32.1% | −42.8% | −44.4% |
| EPUB | epub (2) | 2 | 772,408 | 759,055 | +1.0% | −0.3% | −22.1% | −32.6% | −33.7% |
| Numbers, Pages, Keynote | iwork | 3 | 2,199,099 | 993,285 | +9.0% | +8.5% | −1.3% | −10.4% | −12.9% |
| Numbers, Pages, Keynote | iwork (2) | 5 | 2,193,349 | 1,893,944 | +1.2% | +1.2% | −23.4% | −28.6% | −29.0% |
| Microsoft Project | ms-project | 6 | 2,160,128 | 119,274 | +46.2% | +58.7% | −2.1% | −1.3% | −11.5% |
| Kindle (MOBI, AZW3) | mobi-azw3 | 2 | 2,375,202 | 2,148,374 | +2.3% | +1.0% | −0.4% | −13.4% | −14.0% |
| Kindle (MOBI, AZW3) | mobi-azw3 (2) | 2 | 2,045,642 | 1,687,223 | +5.4% | +2.5% | −0.5% | −10.2% | −11.5% |
| DjVu | djvu | 5 | 2,199,217 | 1,863,261 | −0.3% | +0.1% | +0.1% | +0.1% | +0.1% |
| DjVu | djvu (2) | 10 | 1,039,255 | 1,028,055 | −0.1% | −0.2% | +0.1% | +0.1% | +0.1% |
| WordPerfect, Works, Lotus | old-word-processors | 12 | 658,249 | 96,142 | +22.2% | +14.6% | +0.9% | +0.8% | −4.6% |
| WordPerfect, Works, Lotus | old-word-processors (2) | 9 | 249,555 | 111,624 | +15.4% | +2.7% | −0.2% | −0.4% | −5.7% |

</details>

<details>
<summary><b>AI models</b>, 3 kinds: 5% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/ai-models-dark.svg">
  <img alt="AI models. The table below has the numbers." src="images/kinds/ai-models-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| PyTorch | neural-pytorch | 1 | 2,269,612 | 1,825,650 | +5.4% | +8.6% | −9.5% | −9.5% | −9.7% |
| PyTorch | neural-pytorch (2) | 1 | 5,534,328 | 5,105,186 | +0.4% | −1.0% | −8.0% | −8.0% | −8.0% |
| Safetensors | neural-safetensors | 1 | 2,500,000 | 1,804,974 | +8.5% | −3.9% | −6.2% | −6.2% | −6.2% |
| Safetensors | neural-safetensors (2) | 2 | 3,000,000 | 1,774,530 | +15.3% | +3.1% | −7.0% | −6.4% | −6.9% |
| Language models (GGUF) | neural-gguf | 2 | 3,000,000 | 2,955,411 | −0.2% | −0.9% | −0.8% | −0.8% | −0.8% |
| Language models (GGUF) | neural-gguf (2) | 2 | 3,000,000 | 2,974,078 | same | −0.4% | −0.4% | −0.3% | −0.3% |

</details>

<details>
<summary><b>Records and scripts</b>, 4 kinds: 5% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/records-and-scripts-dark.svg">
  <img alt="Records and scripts. The table below has the numbers." src="images/kinds/records-and-scripts-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Health records (FHIR) | health-records | 12 | 1,592,862 | 125,979 | +12.3% | +9.9% | −13.7% | −13.8% | −26.3% |
| Health records (FHIR) | health-records (2) | 12 | 1,263,361 | 45,588 | +25.7% | +17.2% | −11.3% | −11.3% | −33.4% |
| Minified JavaScript | minified-js | 3 | 961,368 | 223,660 | +24.3% | +11.5% | −4.3% | −4.7% | −21.7% |
| Minified JavaScript | minified-js (2) | 4 | 1,572,714 | 423,293 | +23.6% | +17.7% | −2.1% | −2.5% | −17.6% |
| OFX, EDIFACT, X12 | business-records | 13 | 1,065,505 | 14,803 | +19.0% | +9.6% | −0.1% | −0.4% | −15.2% |
| OFX, EDIFACT, X12 | business-records (2) | 1 | 1,576 | 691 | −6.5% | −4.6% | −4.1% | −4.1% | −12.6% |
| XBRL | xbrl | 12 | 260,452 | 26,381 | +21.5% | +2.5% | +0.3% | −0.4% | −12.9% |

</details>

<details>
<summary><b>More games</b>, 4 kinds: 3% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/more-games-dark.svg">
  <img alt="More games. The table below has the numbers." src="images/kinds/more-games-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Chess games (PGN) | chess | 10 | 36,248 | 10,987 | +23.8% | +6.0% | −4.7% | −4.7% | −27.3% |
| Chess games (PGN) | chess (2) | 6 | 243,347 | 47,512 | +30.8% | +18.0% | −18.6% | −18.6% | −29.0% |
| Source 2 | source2-games | 12 | 2,165,018 | 1,591,781 | +13.3% | +11.5% | −1.4% | −1.6% | −3.6% |
| Source 2 | source2-games (2) | 12 | 2,180,747 | 851,118 | +44.7% | +22.9% | −1.2% | −11.3% | −14.2% |
| Replays | game-replays | 12 | 1,557,112 | 1,531,974 | −0.2% | same | same | same | same |
| Replays | game-replays (2) | 4 | 2,197,335 | 1,666,083 | +6.6% | +6.6% | −0.6% | −0.9% | −2.6% |
| Game Boy games | console-roms | 4 | 2,195,456 | 403,843 | +26.6% | +25.3% | same | −0.7% | −13.2% |
| Game Boy games | console-roms (2) | 3 | 1,146,880 | 139,716 | +26.8% | +24.6% | +1.1% | +0.6% | −11.2% |

</details>

<details>
<summary><b>Chips and circuits</b>, 5 kinds: 1% smaller than 7-Zip Ultra at Balanced</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="images/kinds/chips-and-circuits-dark.svg">
  <img alt="Chips and circuits. The table below has the numbers." src="images/kinds/chips-and-circuits-light.svg">
</picture>

| Kind | Folder | Files | Bytes | 7-Zip Ultra | zstd | Fast | Balanced | Maximum | Ultra |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| FPGA bitstreams | fpga | 1 | 1,000,000 | 305,930 | +6.6% | +3.9% | −2.9% | −2.8% | −5.9% |
| FPGA bitstreams | fpga (2) | 1 | 1,000,000 | 407,735 | +8.2% | +3.7% | −3.4% | −3.4% | −8.5% |
| KiCad | kicad | 12 | 371,929 | 34,685 | +39.9% | +16.9% | −2.5% | −2.6% | −32.4% |
| KiCad | kicad (2) | 6 | 2,198,813 | 244,752 | +41.6% | +35.3% | −3.4% | −4.3% | −30.5% |
| Chip libraries (Liberty, LEF, DEF) | chip-libraries | 6 | 2,199,633 | 185,132 | +53.2% | +29.6% | +1.5% | +1.3% | −45.4% |
| Chip libraries (Liberty, LEF, DEF) | chip-libraries (2) | 13 | 1,123,155 | 157,871 | +35.6% | +19.3% | −5.9% | −5.9% | −20.2% |
| Chip layouts (GDSII, OASIS) | chip-layouts | 12 | 1,748,423 | 571,164 | +20.1% | +14.3% | −3.3% | −3.6% | −13.2% |
| Chip layouts (GDSII, OASIS) | chip-layouts (2) | 11 | 427,910 | 32,776 | +211.8% | +34.2% | +5.0% | +10.6% | −34.6% |
| Waveforms (VCD, FST) | waveforms | 5 | 2,199,924 | 406,486 | +87.3% | +40.4% | +10.8% | +10.4% | −6.8% |
| Waveforms (VCD, FST) | waveforms (2) | 4 | 2,199,886 | 116,677 | +61.6% | +73.0% | −6.0% | −6.3% | −29.0% |

</details>
