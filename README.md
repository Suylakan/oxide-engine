# Oxide Engine

Saf Rust ile **sıfırdan yazılmış** web tarayıcısı ve tarayıcı motoru. Chromium, WebView2, Servo ya da hazır bir JavaScript motoru kullanmaz: HTML ve CSS işleme, sayfa düzeni, çizim, JavaScript sanal makinesi ve düzenli ifadeler bu depodaki kodla çalışır.

## Özellikler

**Motor**
- HTML ayrıştırıcı, gölge ağaçları (shadow DOM) destekli DOM
- CSS: flex, grid, tablo, çok sütun, `sticky`, geçişler ve `@keyframes`
- JavaScript: ayrıştırıcı, bytecode derleyici, yığın tabanlı sanal makine, çöp toplayıcı, ES modülleri, BigInt, `Intl` (Türkçe ve İngilizce)
- Web API'leri: `fetch`, WebSocket, canvas 2D, worker'lar, `Element.animate()`
- Kendi TrueType, CFF, WOFF/WOFF2, Inflate ve Brotli okuyucuları

**Tarayıcı**
- Her sekme ayrı bir iş parçacığında çalışır; ağır bir sayfa pencereyi kilitlemez
- Gizli pencereler, oturum geri yükleme, yer imleri, geçmiş, indirmeler
- Sayfada bulma, yakınlaştırma, tam ekran, konsol, açık ve koyu tema
- Yazdırma, PDF'e aktarma, sayfa kaydetme, dokunmatik ekran desteği

## Derleme

Windows ve Rust 1.85 ya da üstü (2024 edition) gerekir.

```powershell
cargo build --release
```

Çıktı: `target\release\oxide-engine.exe`. Derlemeden önce açık olan tarayıcıyı kapatın.

## Komut satırı

Pencere açmadan inceleme yapmak için:

| Komut | Sonuç |
|---|---|
| `oxide-engine --diag <url> <dosya.txt>` | Hatalar, süreler ve sayfa düzeni raporu |
| `oxide-engine --shot <url> <dosya.png>` | Sayfanın ekran görüntüsü |
| `oxide-engine --pdf <url> <dosya.pdf>` | Sayfanın PDF çıktısı |
| `oxide-engine --js <dosya.js>` | Betiği yalnızca JavaScript motorunda çalıştırır |

Program bir pencere uygulaması olduğu için PowerShell'de bitmesini beklemek gerekir:

```powershell
Start-Process .\target\release\oxide-engine.exe -ArgumentList '--shot','https://example.com/','shot.png' -Wait
```

## Testler

```powershell
cargo test
```

Rust testlerinin yanında `src/js/tests/` ve `src/web/tests/` altındaki JavaScript ve DOM testlerini de çalıştırır.

## Proje yapısı

| Yol | İçerik |
|---|---|
| `src/main.rs`, `src/shell.rs`, `src/tab.rs` | Pencere, tarayıcı arayüzü, sekmeler |
| `src/html.rs`, `src/dom.rs` | HTML ayrıştırıcı ve DOM |
| `src/css.rs`, `src/style.rs`, `src/layout.rs` | CSS, stil hesaplama, sayfa düzeni |
| `src/paint.rs`, `src/svg.rs`, `src/filter.rs` | Çizim, SVG, filtreler |
| `src/js/` | JavaScript motoru |
| `src/web/` | Web API'leri ve olay döngüsü |
| `src/net.rs`, `src/socket.rs` | HTTP, çerezler, önbellek, WebSocket |
| `src/fonts.rs`, `src/ttf.rs`, `src/webfont.rs` | Yazı tipleri |
| `yedek/` | Projenin eski bir sürümünün yedeği |

Ayrıntılı mimari, güvenlik kuralları ve ölçümler [CLAUDE.md](CLAUDE.md) dosyasında, proje raporu [Oxide-Rapor.pdf](Oxide-Rapor.pdf) dosyasındadır.

## Veriler

Profil `%LOCALAPPDATA%\Oxide` klasöründe tutulur. Çerezler ve site verileri Windows kullanıcısına özel olarak şifrelenir; geçmiş ve yer imleri düz metindir.

## Bilinen eksikler

- `<video>` ve `<audio>` oynatılmaz
- WebAssembly, WebGL, WebRTC, Web Audio ve service worker yoktur
- Sağdan sola yazılan diller ile Arap ve Hint yazıları desteklenmez
- `contenteditable` ile düzenleme ve `<select multiple>` yoktur
- Bazı siteler tanımadıkları tarayıcılara bot kontrolü gösterir

Tam liste [CLAUDE.md](CLAUDE.md) içindeki "Known Gaps" bölümündedir.

## Lisans

[GPL-3.0](LICENSE)
