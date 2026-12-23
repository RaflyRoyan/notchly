# Notchly

Notch kecil untuk Windows: pil hitam di tengah atas layar yang berisi jam, kontrol
musik, volume, timer/Pomodoro, dan jadwal shalat. Ditulis dengan Rust sebagai aplikasi Win32
biasa, tanpa WebView dan tanpa akses internet. Hasilnya satu file `.exe`.

Notchly dibuat untuk pemakaian pribadi. Idenya terinspirasi dari Poni, tetapi
tidak memakai kode atau aset Poni dan tidak berhubungan dengan proyek itu.

## Build

Yang dibutuhkan:

- Windows 10 atau 11, 64-bit.
- Rust untuk target `x86_64-pc-windows-msvc` (dibuat dengan Rust 1.100.1).
- Visual Studio Build Tools dengan beban kerja C++ (linker MSVC dan Windows SDK).

```powershell
cargo build --release
.\target\release\notchly.exe
```

Tidak ada installer. `.exe` boleh disalin ke folder mana saja.

## Cara pakai

Pil kecil menampilkan jam, serta pemakaian CPU dan RAM PC. Di sebelah kanannya muncul sisa waktu selama timer
berjalan atau dijeda, atau ikon nada saat musik diputar.

Sorot pil dengan mouse untuk membukanya. Pil menutup lagi sekitar 0,3 detik
setelah mouse keluar. Notchly hanya dikendalikan dengan mouse.

- **Musik:** judul, artis, sampul, serta tombol sebelumnya, play/pause, dan
  berikutnya untuk sesi media yang sedang aktif menurut Windows. Tombol yang
  tidak didukung pemutar tampil redup. Tanpa sesi media tertulis
  "Tidak ada musik".
- **Posisi lagu:** garis di bawah tombol musik. Klik garisnya untuk loncat, kalau
  pemutarnya mendukung.
- **Volume:** klik atau tarik slider untuk mengatur perangkat output default.
  Klik ikon speaker untuk mute. Menaikkan slider saat mute menyalakan suara lagi.
- **Mikrofon:** klik ikon mikrofon untuk membisukannya di Windows. Selama bisu, pil
  kecil menampilkan ikon mikrofon dicoret.
- **Scroll:** putar roda mouse di atas pil untuk mengubah volume, 2% per langkah.
  Di atas tulisan timer, scroll mengubah durasi timer.
- **Timer:** klik tulisan timer untuk memilih Pomodoro (25/5 menit) atau 5, 10,
  15, dan 30 menit. Untuk durasi lain (1-180 menit), scroll di atas tulisan timer.
  Durasi yang terakhir dijalankan diingat. Pilihan hanya bisa diganti saat timer tidak berjalan dan tidak
  dijeda. Ada tombol mulai/jeda dan reset. Saat waktu habis, suara notifikasi
  Windows diputar dan pil membuka 5 detik (kalau pil sedang tidak disembunyikan).
  Fase Pomodoro berikutnya harus dimulai sendiri.
- **Jadwal shalat:** pilih kota di menu tray. Pil yang terbuka menampilkan waktu
  shalat berikutnya. Pengingat muncul 10 menit sebelumnya (bisa diubah) dan saat
  waktunya masuk: suara notifikasi Windows diputar dan pil membuka 5 detik. Tulisan
  "Waktu ..." tampil selama 10 menit. Kalau pil sedang
  tersembunyi, hanya suaranya yang diputar.
- **Tanggal Hijriah** tampil di pil yang terbuka.

Klik ikon Notchly di tray (klik kiri atau kanan) untuk membuka menu:

| Menu | Fungsi |
|---|---|
| Sembunyikan / Tampilkan | Menyembunyikan atau menampilkan pil |
| Jalankan saat Windows menyala | Autostart, mati secara default. Tidak tercentang juga kalau dimatikan di Task Manager |
| Format 24 jam | Jam 24 atau 12 jam |
| Tampilkan CPU dan RAM | Pemakaian CPU dan RAM di pil kecil, nyala secara default |
| Jadwal shalat | Memilih kota, atau "Mati" (default) |
| Pengingat shalat | 5, 10, 15, atau 30 menit sebelumnya, atau hanya saat waktunya masuk. Bunyi bisa dimatikan |
| Tanggal Hijriah | Mati, sesuai hitungan, atau dikoreksi 1 hari |
| Monitor | Monitor untuk pil. Hanya ada kalau monitor lebih dari satu |
| Keluar | Menutup Notchly |

Pil juga tersembunyi sendiri saat ada aplikasi fullscreen di monitor yang sama.
Menjalankan Notchly dua kali tidak membuka pil kedua.

### `--hardware`

Secara default Notchly menggambar dengan CPU (WARP) supaya hemat RAM.
`notchly.exe --hardware` memakai GPU. Di PC uji, mode itu memakai sekitar 32 MB
RAM, di atas target 30 MB. Autostart tidak menyertakan argumen ini.

## Lokasi data

| Apa | Di mana | Kapan dibuat |
|---|---|---|
| Pengaturan | `%APPDATA%\Notchly\config.toml` | Saat pengaturan diganti, atau timer dimulai dengan durasi baru |
| Log error, maksimal 1 MB | `%APPDATA%\Notchly\notchly.log` | Saat ada error |
| Autostart | Nilai `Notchly` di `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` | Saat autostart dinyalakan |

`config.toml` yang rusak diganti namanya menjadi `config.toml.bak` dan nilai
default dipakai. Log tidak memuat judul lagu.

### Menghapus semuanya

1. Matikan "Jalankan saat Windows menyala" di menu tray, lalu pilih "Keluar".
2. Hapus `notchly.exe`.
3. Hapus folder `%APPDATA%\Notchly` kalau ada.

Kalau `.exe` sudah terlanjur dihapus, hapus nilai autostart dengan:

```powershell
reg delete HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v Notchly /f
```

## Hasil terhadap target

| Ukuran | Target | Notchly | Poni (pembanding) |
|---|---|---|---|
| RAM (private working set) | < 30 MB | 4,26 MB | 274,40 MB |
| CPU saat diam | < 0,1% | 0,0000% | 0,4681% |
| Ukuran `.exe` | < 5 MB | 0,52 MB | 16,63 MB |

Diukur bersamaan pada 2026-12-23 saat layar terkunci. Fitur Poni lebih banyak dan
Poni sudah berjalan belasan jam, jadi ini perbandingan kasar. RAM Notchly naik
saat dipakai: paling tinggi 10,07 MB dalam uji beban 10 menit.


Rincian dan cara ukur ada di [docs/measurements.md](docs/measurements.md).

## Batasan yang diketahui

- Mikrofon yang dibisukan adalah default Windows, baik yang biasa maupun yang untuk
  panggilan. Aplikasi yang memakai mikrofon lain tidak terpengaruh. Mikrofon tetap
  bisu setelah Notchly ditutup.
- Posisi lagu berasal dari pemutar. Pemutar yang tidak melaporkannya, dan siaran
  langsung, hanya menampilkan garis kosong.
- CPU dan RAM dibaca tiap 2 detik, hanya selama pil terlihat. Angka CPU adalah
  waktu sibuk semua core, jadi bisa berbeda dari Task Manager.
- Jadwal shalat dihitung tanpa internet untuk pusat kota, memakai sudut Kemenag.
  Dibanding 90 waktu resmi (6 kota, 3 tanggal), 83 sama persis dan 7 berbeda
  1 menit. Waktunya mengikuti zona waktu PC.
- Pil hanya muncul di satu monitor. Kalau monitor yang dipilih dilepas, pil pindah
  ke monitor utama sampai monitor itu tersambung lagi.
- Tanggal Hijriah dihitung dengan kriteria MABIMS dan cocok dengan 15 tanggal
  penetapan Kemenag dari 2023 sampai 2026. Hasil sidang isbat tetap bisa berbeda;
  pakai koreksi di menu. Tanggal berganti pada tengah malam, bukan saat Maghrib.
- Pil selalu di atas, jadi klik pada area yang tertutup pil (misalnya bagian
  tengah title bar) masuk ke Notchly. Aplikasi notch lain memakai tempat yang
  sama dan akan bertumpuk.
- Hanya satu sesi media yang ditampilkan, yaitu pilihan Windows.
- Sampul yang filenya lebih dari 8 MB atau gambarnya lebih dari 4096 x 4096
  piksel tidak ditampilkan.
- Timer tidak disimpan: menutup Notchly menghapusnya. Status "Sembunyikan" juga
  tidak disimpan.
- Pengaturan animasi Windows hanya dibaca saat Notchly mulai.
- Autostart menunjuk ke lokasi `.exe` saat dinyalakan. Setelah `.exe` dipindah,
  nyalakan lagi.
- Tidak ada jendela pengaturan dan tidak ada auto-update.
- Pengukuran hanya dilakukan di satu PC dengan skala layar 100%. Sleep/resume,
  pergantian monitor utama, Alt+Tab, dan pemulihan setelah layanan media Windows
  dimulai ulang belum diuji langsung.
