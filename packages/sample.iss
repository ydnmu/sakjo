; Test product as an Inno Setup package. Needs the Inno Setup compiler.
#ifndef Out
  #define Out "out"
#endif
#ifdef Machine
  #define Rights "admin"
  #define FixtureName "sample-inno-machine"
#else
  #define Rights "lowest"
  #define FixtureName "sample-inno"
#endif
[Setup]
AppId=SakjoFixture-inno
AppName=Sakjofix Inno
AppVersion=1.0
AppPublisher=Sakjo Fixtures
DefaultDirName={autopf}\Sakjofix Inno
PrivilegesRequired={#Rights}
UninstallDisplayIcon={app}\sample.exe
OutputDir={#Out}
OutputBaseFilename={#FixtureName}
[Files]
Source: "{#Out}\inno\sample.exe"; DestDir: "{app}"
Source: "{#Out}\payload\engine.dll"; DestDir: "{app}"
Source: "{#Out}\payload\effect.dll"; DestDir: "{app}\plugins"
[Icons]
Name: "{autoprograms}\Sakjofix Inno"; Filename: "{app}\sample.exe"
