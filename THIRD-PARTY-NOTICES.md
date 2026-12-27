# Third-Party Notices

本项目在构建时通过 `include_bytes!` 内嵌以下第三方组件：

## CFR (Class File Reader)

- 文件：`crates/cosmic-lib/assets/cfr.jar`
- 版本：0.152
- 项目主页：https://www.benf.org/other/cfr/
- 源码仓库：https://github.com/leibnitz27/cfr
- 许可：MIT License

```text
MIT License

Copyright (c) 2011-2019 Lee Benfield - https://www.benf.org/other/cfr

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Monitor Eye 模块 Rust 依赖

以下 Rust crate 通过 `Cargo.lock` 固定版本并随二进制静态链接，其许可文本见各自 crate 源码包：

| crate | 版本 | 许可 | 项目主页 |
|---|---|---|---|
| `rsa` | 0.9.x | MIT OR Apache-2.0 | https://github.com/RustCrypto/RSA |
| `sha1` | 0.10.x | MIT OR Apache-2.0 | https://github.com/RustCrypto/hashes |
| `base64` | 0.22.x | MIT OR Apache-2.0 | https://github.com/marshallpierce/rust-base64 |
| `rand` | 0.8.x | MIT OR Apache-2.0 | https://github.com/rust-random/rand |
| `regex` | 1.x | MIT OR Apache-2.0 | https://github.com/rust-lang/regex |
| `html-escape` | 0.3.x | MIT | https://github.com/modood/html-escape |
