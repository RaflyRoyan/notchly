# Pengukuran Notchly

## Task 1: gerbang RAM prototipe pil (2026-12-22)

**Keputusan: mode default adalah WARP (penggambaran software).** Mode hardware
melewati batas 30 MB; WARP jauh di bawahnya.

### Lingkungan

- Windows build 26300, Intel Core i7-12700 (20 core logis), RAM 31,7 GB.
- Intel UHD Graphics 770, driver 32.0.101.5768. Ada juga driver layar virtual
  "USB Mobile Monitor Virtual Display" 2.0.0.1.
- Monitor utama 1920 x 1080, skala 100%.
- PC sedang dipakai dan RAM hampir penuh: sisa 0,8 sampai 2,2 GB selama
  pengukuran.

### Cara ukur

```powershell
cargo build --release
.\target\release\notchly.exe                 # WARP; tambahkan --hardware untuk GPU
.\scripts\measure.ps1 -ProcessName notchly   # diam 300 detik, lalu CPU 60 detik
```

`RAM` adalah private working set. `Commit` (private bytes) dan `WS` (seluruh
working set) dibaca terpisah setelah `measure.ps1` selesai, sebagai pembanding.

### Hasil

| Mode | Run | RAM (MB) | CPU (%) | `.exe` (MB) | Commit (MB) | WS (MB) |
|---|---|---|---|---|---|---|
| Hardware | 1 | 31,76 | 0,0026 | 0,21 | 50,84 | 54,07 |
| Hardware | 2 | 31,73 | 0,0000 | 0,21 | 50,86 | 54,04 |
| WARP | 1 | 3,11 | 0,0000 | 0,21 | 4,80 | 17,65 |
| WARP | 2 | 2,93 | 0,0000 | 0,21 | 4,47 | 17,47 |
| Build akhir, tanpa argumen (WARP) | 1 | 3,01 | 0,0000 | 0,21 | 4,57 | 17,55 |

Empat baris pertama diukur saat hardware masih default dan WARP dipilih dengan
`--warp` (argumen ini sekarang tidak dipakai lagi). Baris terakhir diukur setelah WARP dijadikan default.

Antar-run selisihnya di bawah 0,2 MB.

### Catatan

- Mode hardware melewati batas sekitar 1,75 MB.
- Saat RAM PC hampir penuh, Windows bisa memangkas working set. Karena itu
  angka RAM bisa lebih tinggi di PC yang lega. `Commit` WARP (di bawah 5 MB)
  menunjukkan pemakaian memori privatnya memang kecil.
- Angka ini untuk pil diam. CPU saat animasi ada di bagian Task 5.
- `--hardware` memakai GPU, untuk membandingkan lagi nanti.

## Task 5: jendela interaktif (2026-12-22)

PC yang sama seperti Task 1, monitor 1920 x 1080, skala 100%.

### Cara ukur

- Animasi: pil dibuka-tutup terus selama 30 detik dengan mengirim `WM_MOUSEMOVE`
  ke jendelanya tiap 0,7 detik. Tiap siklus berisi 0,4 detik animasi dan jeda
  tutup 0,3 detik. CPU dihitung dari waktu proses.
- Diam: setelah animasi itu, `measure.ps1 -IdleSeconds 5` (sampel CPU 60 detik).
  Pengukuran 300 detik dilakukan di Task 9.
- Hanya run dengan pil terlihat sepanjang pengukuran yang dicatat. Saat layar
  terkunci pil tersembunyi, jadi run seperti itu tidak dihitung.

### Hasil

| Mode | CPU animasi (% satu core) | CPU animasi (% total, 20 core) | RAM awal (MB) | RAM setelah animasi (MB) | Commit setelah animasi (MB) |
|---|---|---|---|---|---|
| WARP, tanpa musik | 4,03 | 0,202 | 3,23 | 6,19 | 8,78 |
| WARP, dengan sampul, judul, dan volume (data uji) | 6,30 | 0,315 | 3,35 | 7,22 | 11,24 |
| Hardware, tanpa musik | 7,08 | 0,354 | 33,71 | 36,13 | 55,62 |

Diam setelah animasi (WARP, tanpa musik): RAM 6,19 MB, CPU 0,0026%, `.exe` 0,25 MB.

### Catatan

- WARP tetap jauh di bawah batas 30 MB. Mode hardware tetap melewatinya, dan
  CPU animasinya di sini tidak lebih rendah.
- Tiap baris animasi berasal dari satu run. Run WARP lain selama 10 detik
  menghasilkan 2,3% satu core, jadi angkanya bervariasi menurut beban PC.

## Task 6: musik (2026-12-22)

PC yang sama seperti Task 1, mode WARP, monitor 1920 x 1080, skala 100%.

### Cara ukur

Sesi media uji milik sendiri (bukan pemutar pengguna) berstatus memutar, dengan
judul, artis, dan sampul 3000 x 3000. Pil dibuka dua kali, dan lagu diganti 40
kali berturut-turut dengan sampul bergantian. Setelah itu
`measure.ps1 -IdleSeconds 5` (sampel CPU 60 detik) dengan lagu tetap diputar.

### Hasil

| Keadaan | RAM (MB) | CPU (%) | `.exe` (MB) | Commit (MB) | WS (MB) |
|---|---|---|---|---|---|
| Musik tampil, pil belum pernah dibuka | 4,35 | - | 0,31 | 6,47 | 29,39 |
| Setelah pil dibuka dan 40 lagu | 6,93 | - | 0,31 | 11,28 | 32,53 |
| Diam, lagu diputar | 6,66 | 0,0000 | 0,31 | 10,94 | 32,34 |

### Catatan

- RAM naik sekitar 0,5 sampai 2 MB dari Task 5 (4,6 sampai 6,2 MB), masih jauh
  di bawah batas 30 MB. `.exe` naik dari 0,25 menjadi 0,31 MB.
- WS naik dari sekitar 17,5 menjadi 32 MB. Selisihnya dengan RAM adalah halaman
  yang bisa dipakai bersama proses lain, misalnya DLL Windows.
- Angka berasal dari satu run.

## Task 7: volume (2026-12-22)

PC yang sama seperti Task 1, mode WARP, monitor 1920 x 1080, skala 100%.

### Cara ukur

Volume mengikuti perangkat output default, dan pemutar musik pengguna sedang
tampil. Pil tidak dibuka. `measure.ps1 -IdleSeconds 5` (sampel CPU 60 detik).

### Hasil

| Keadaan | RAM (MB) | CPU (%) | `.exe` (MB) | Commit (MB) | WS (MB) |
|---|---|---|---|---|---|
| Diam, volume dan musik tampil | 4,40 | 0,0013 | 0,32 | 6,53 | 30,23 |

### Catatan

- RAM hampir sama dengan Task 6 (4,35 MB untuk pil yang belum pernah dibuka).
- Memulai volume memakan sekitar 15 ms di thread UI, dan pindah perangkat 0,5
  sampai 9 ms (build debug, perangkat yang tidak dipakai).
- Angka berasal dari satu run.

## Task 8: tray, pengaturan, dan log (2026-12-22)

PC yang sama seperti Task 1, mode WARP, monitor 1920 x 1080, skala 100%.

### Cara ukur

Ikon tray terpasang, menu dan pil tidak dibuka, volume dan pemutar musik pengguna
sedang tampil. `measure.ps1 -IdleSeconds 5` (sampel CPU 60 detik).

### Hasil

| Keadaan | RAM (MB) | CPU (%) | `.exe` (MB) | Commit (MB) | WS (MB) |
|---|---|---|---|---|---|
| Diam, dengan ikon tray | 4,31 | 0,0052 | 0,51 | 6,30 | 31,31 |

### Catatan

- RAM hampir sama dengan Task 7 (4,40 MB). `.exe` naik dari 0,32 menjadi 0,51 MB.
- Angka berasal dari satu run.

## Task 9: hasil akhir dan perbandingan dengan Poni (2026-12-23)

PC yang sama seperti Task 1, mode WARP, monitor 1920 x 1080, skala 100%.
Kode Notchly: commit 2f69801.

### Cara ukur

`measure.ps1` dijalankan bersamaan untuk Notchly dan Poni (sampel CPU 60 detik).
Layar terkunci selama kedua run. Notchly baru dijalankan; Poni sudah berjalan
sejak hari sebelumnya.

- Run 1: diam 300 detik, tanpa pengecualian.
- Run 2: diam 5 detik, Poni dengan `-Exclude devenv.exe,PerfWatson2.exe`.

### Hasil

| Run | Aplikasi | Proses | RAM (MB) | CPU (%) | `.exe` (MB) |
|---|---|---|---|---|---|
| 1 | Notchly | 1 | 4,36 | 0,0000 | 0,52 |
| 1 | Poni, termasuk Visual Studio | 18 | 2.109,93 | 0,5057 | 16,63 |
| 2 | Notchly | 1 | 4,26 | 0,0000 | 0,52 |
| 2 | Poni | 11 | 274,40 | 0,4681 | 16,63 |

### Uji beban (2026-12-22, commit 8f86fdf)

Sesi media buatan sendiri mengganti lagu 612 kali dalam 10 menit, sambil pil
dibuka dan ditutup berulang. Pil tersembunyi mulai sekitar menit ke-5.

| Saat | RAM (MB) | Commit (MB) | Handle |
|---|---|---|---|
| Sebelum | 4,43 | 6,44 | 311 |
| Tertinggi (menit 5) | 10,07 | 14,80 | 348 |
| 30 detik setelah selesai | 8,27 | 14,91 | 353 |

### Catatan

- Angka Poni di run 1 tidak dipakai: Visual Studio dibuka lewat Poni, sehingga
  ikut terhitung sebagai proses anaknya. Karena itu `measure.ps1` diberi
  `-Exclude`.
- Uji beban tidak diulang setelah perbaikan terakhir (8f86fdf..2f69801). Setelah
  uji, RAM tidak kembali ke angka awal. Kebocoran lambat belum bisa disingkirkan
  tanpa pemakaian lebih lama.
- Belum diuji: 1 jam dengan musik, sleep/resume, dan ganti monitor utama.
