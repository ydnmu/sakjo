; The program inside every test package. Exits at once, or stays open for /hold.
Unicode true
SilentInstall silent
RequestExecutionLevel user
Name "Sakjofix"
OutFile "${OUT}\sample.exe"
VIProductVersion "1.0.0.0"
VIAddVersionKey "ProductName" "${PRODUCT}"
VIAddVersionKey "CompanyName" "Sakjo Fixtures"
VIAddVersionKey "FileDescription" "${PRODUCT}"
VIAddVersionKey "FileVersion" "1.0.0.0"
VIAddVersionKey "LegalCopyright" "Test data"
!include FileFunc.nsh
Section
  ${GetParameters} $0
  StrCmp $0 "/hold" 0 done
  Sleep 120000
done:
SectionEnd
