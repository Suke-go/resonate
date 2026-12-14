## Resonate 0.1.0

コンタクトマイクの振動をスピーカーに戻す音響実験アプリです。基本 FB、疲労と回復、反復、疲労と反復の4モード、24帯域の表示、機器なしで試せる仮想鉄箱を収録しています。

- Windows x64 は `Resonate-windows-x64.zip` を展開して Resonate.exe を起動してください。WebView2 が必要です。予備の Backup.pyw には Python 3 と tkinter が必要です。
- Apple Silicon 搭載の Mac は `Resonate-macos-arm64.zip`、Intel Mac は `Resonate-macos-x64.zip` を選び、展開した Resonate.app を使用してください。
- Windows 版は配布者署名なし、macOS 版はアドホック署名のみで未公証です。実機のマイク・アンプを含めた動作は未検証です。

最初はアンプを絞り、オーディオインターフェースの Direct Monitor を切ってください。実機では「入力を計測」でレベルを確認した後、出力を開きます。アプリが前面にあるときは Esc で停止できます。
