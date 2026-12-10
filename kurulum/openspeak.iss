; OpenSpeak kurulum programı (Inno Setup 6).
; Doğrudan derleme: kurulum\derle.ps1 (sürüm numarasını Cargo.toml'dan alır).
; Her şey tek klasöre kurulur: C:\Program Files\OpenSpeak
;   OpenSpeak.exe   uygulama (tek dosya, ek DLL gerektirmez)
;   veri\           ayarlar ve kimlik (kullanıcılar yazabilir)

#ifndef Surum
  #define Surum "0.0.0"
#endif

[Setup]
AppId={{5B1029B3-7EEA-4B92-8DAD-6EACF34247AE}
AppName=OpenSpeak
AppVersion={#Surum}
AppVerName=OpenSpeak {#Surum}
AppPublisher=OpenSpeak
AppPublisherURL=https://github.com/Wiblegon/ses-yayin-sunucu
DefaultDirName={autopf}\OpenSpeak
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=admin
; Sadece test için komut satırından /CURRENTUSER ile yönetici olmadan kurulabilir.
PrivilegesRequiredOverridesAllowed=commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dagitim
OutputBaseFilename=OpenSpeak-Kurulum
SetupIconFile=..\crates\uygulama\simge\openspeak.ico
UninstallDisplayIcon={app}\OpenSpeak.exe
UninstallDisplayName=OpenSpeak
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "tr"; MessagesFile: "compiler:Languages\Turkish.isl"

[Tasks]
Name: "masaustu"; Description: "Masaüstüne kısayol koy"; GroupDescription: "Kısayollar:"

[Dirs]
Name: "{app}\veri"; Permissions: users-modify

[Files]
Source: "..\target\release\OpenSpeak.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\OpenSpeak"; Filename: "{app}\OpenSpeak.exe"
Name: "{autodesktop}\OpenSpeak"; Filename: "{app}\OpenSpeak.exe"; Tasks: masaustu

[Run]
; Güvenlik duvarı izni (ilk açılışta Windows'un soru sormaması için). Önce eskisi silinir, çift kayıt olmasın.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""OpenSpeak"""; Flags: runhidden waituntilterminated; Check: IsAdminInstallMode
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""OpenSpeak"" dir=in action=allow program=""{app}\OpenSpeak.exe"" enable=yes"; Flags: runhidden waituntilterminated; Check: IsAdminInstallMode
Filename: "{app}\OpenSpeak.exe"; Description: "OpenSpeak'i şimdi aç"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""OpenSpeak"""; Flags: runhidden waituntilterminated; RunOnceId: "GuvenlikDuvari"; Check: IsAdminInstallMode

[UninstallDelete]
; Kaldırınca hiçbir şey arkada kalmasın.
Type: filesandordirs; Name: "{app}\veri"
Type: dirifempty; Name: "{app}"
