param([string]$Sdk='D:\Android\sdk')
$ErrorActionPreference='Stop'
$tools=Join-Path $Sdk 'build-tools\35.0.1'
$android=Join-Path $Sdk 'platforms\android-35\android.jar'
$out=Join-Path $PSScriptRoot 'build'
$classes=Join-Path $out ("classes-"+[guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $classes -Force | Out-Null
function Check-Result { if ($LASTEXITCODE) {throw "Build failed ($LASTEXITCODE)"} }
& "$tools\aapt2.exe" compile --dir "$PSScriptRoot\res" -o "$out\res.zip"
Check-Result
& "$tools\aapt2.exe" link -I $android --manifest "$PSScriptRoot\AndroidManifest.xml" -o "$out\base.apk" "$out\res.zip"
Check-Result
$javaFiles=(Get-ChildItem "$PSScriptRoot\src\*.java").FullName
javac -encoding UTF-8 --release 8 -classpath $android -d $classes $javaFiles
Check-Result
jar cf "$out\viewer.jar" -C $classes .
Check-Result
& "$tools\d8.bat" --release --lib $android --min-api 26 --output $out "$out\viewer.jar"
Check-Result
jar uf "$out\base.apk" -C $out classes.dex
Check-Result
& "$tools\zipalign.exe" -f 4 "$out\base.apk" "$out\aligned.apk"
Check-Result
$key=Join-Path $env:USERPROFILE '.android\debug.keystore'
if(!(Test-Path -LiteralPath $key)){
 keytool -genkeypair -keystore $key -alias androiddebugkey -keyalg RSA -validity 10000 -dname 'CN=Android Debug' -storepass android -keypass android
 Check-Result
}
& "$tools\apksigner.bat" sign --ks $key --ks-key-alias androiddebugkey --ks-pass pass:android --out "$out\Rotor-Watch.apk" "$out\aligned.apk"
Check-Result
& "$tools\apksigner.bat" verify --verbose "$out\Rotor-Watch.apk"
Check-Result
