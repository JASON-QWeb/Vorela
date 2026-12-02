# Credits & Notices

English · [简体中文](NOTICE_CN.md)

The Rust session and audio scheduler, live studio console, stage page, OBS integration, and launch scripts in this repository are authored by project contributors and released under the MIT License. The Vidu adapter is implemented against the provider's public S2 component API. [Project License](LICENSE) · [Vidu S2 API Docs](https://platform.vidu.cn/vidu-stream/doc/s2-avatar/component/parameters)

Vidu cloud avatar sessions are accessed using your own account; billing and permitted use are governed by Vidu's open platform terms. You are responsible for obtaining the necessary rights for any character artwork, real-person likeness, voice, reference images, and music you use, and for complying with those terms in broadcasts and recordings. [Vidu User Policy](https://platform.vidu.cn/docs/terms-and-policies/user-policy)

When needed, the stage downloads Tencent TRTC Web SDK 5.21.0, verifies its SHA-384 digest, and caches it in the local application data directory. The SDK and its service terms are provided by Tencent. OBS browser sources are configured via the public obs-websocket v5 protocol. [TRTC Docs](https://web.sdk.qcloud.com/trtc/webrtc/v5/doc/en/TRTC.html) · [OBS WebSocket Protocol](https://github.com/obsproject/obs-websocket/blob/master/docs/generated/protocol.md)

Local models are downloaded in an isolated Python environment. The weights, voices, tokenizers, and runtimes for Ming, ZONOS, and Qwen are governed by their respective licenses and terms. If you use a cloned voice, ensure you have permission for the source voice and recordings. macOS system voices are intended for personal preview; use a properly licensed voice source for public broadcasts. [Ming 4-bit Model Card](https://huggingface.co/jorgepb96/Ming-3.0-tts-0.5B-4bit) · [ZONOS3-Mini Model Card](https://huggingface.co/mlx-community/ZONOS3-Mini) · [Qwen Model Card](https://huggingface.co/mlx-community/Qwen2.5-1.5B-Instruct-4bit) · [MLX Audio](https://github.com/Blaizzy/mlx-audio) · [MLX LM](https://github.com/ml-explore/mlx-lm) · [Apple Software License](https://www.apple.com/legal/sla/)

The Douyin live chat connector (signing, query assembly, page parsing, and message decoding in `src/douyin/`) is ported from `douyinLive` commit `af34f7c` by 今晚打打 under the MIT License. Protobuf field numbers come from `douyinlive-proto` v0.1.3. Reference fixtures in `src/douyin/recorded/` were captured from the original `douyinLive` output using `rust-anything`. None of these are official Douyin APIs; use them in accordance with Douyin's terms of service. [douyinLive](https://github.com/jwwsjlm/douyinLive) · [douyinlive-proto](https://github.com/jwwsjlm/douyinlive-proto) · [rust-anything](https://github.com/erkamyaman/rust-anything)

Rust dependency versions are pinned in `Cargo.lock`. The packaging script collects license texts for the active target platform and bundles them at `Contents/Resources/ThirdParty.txt`.

## douyinLive

MIT License

Copyright (c) 2025 今晚打打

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
