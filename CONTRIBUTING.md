# Contributing

Thank you. Reports, translations and code are all welcome.

- **Bugs**: open an issue with the DSM version, the NAS model and the version of the app (Settings). Remove passwords and camera addresses from logs, and do not post pictures of other people.
- **Translations**: edit a file in `web/lang`. Keep the signs `#` and `@`.
- **Code**: talk about larger changes in an issue first. Run `cargo test` in `recorder`, and `./detector/build.sh` for the detector.

## Building the package
You only need this to change the app or to check it; to use it, install the `.spk` from Releases.

1. Install Rust with the target `x86_64-unknown-linux-musl`, and Docker.
2. Download `vendor.tar.xz` from Releases and unpack it in the root folder. `vendor/README.md` lists what is in it.
3. Run `./package.sh`. The package is written to `dist`.

| Folder | What |
|---|---|
| `recorder` | the main program in Rust: web server, login, recording, clean-up |
| `detector` | recognises people, vehicles and pets (Rust, ONNX Runtime, OpenVINO); built in Debian 12 to match DSM |
| `web` | the pages; nothing to build |
| `spk` | the files DSM needs in a package |

## Terms for what you send
By sending a contribution (code, text, translations, pictures) you agree that:

1. You wrote it yourself, or have the right to send it, and nobody else's rights stand against that.
2. You keep your copyright.
3. You give Tien Nguyen a worldwide, permanent, irrevocable, royalty-free, non-exclusive right to use, change, publish, distribute and sublicense it as part of NextSurveillance and of works based on it, **under any licence, commercial licences included**. This also covers your patents, as far as your contribution needs them.
4. Everybody else receives it under the licence of this repository.
5. It comes without warranty.

Write `I agree to CONTRIBUTING.md` in your first pull request. If your employer owns what you write, ask them first.

---

# Góp sức

Cảm ơn bạn. Báo lỗi, sửa bản dịch hay gửi mã đều quý.

Khi gửi phần đóng góp, bạn đồng ý rằng: bạn tự viết hoặc có quyền gửi nó; bạn vẫn giữ bản quyền; bạn cho Tien Nguyen quyền dùng, sửa, phân phối và cấp phép lại phần đó trong NextSurveillance và các sản phẩm dựa trên nó, **kể cả theo giấy phép thương mại**, vĩnh viễn, không thu phí, không độc quyền; người khác nhận nó theo giấy phép của kho này; phần đóng góp không kèm bảo hành.

Ghi `I agree to CONTRIBUTING.md` trong pull request đầu tiên. Bản tiếng Anh là bản chính.
