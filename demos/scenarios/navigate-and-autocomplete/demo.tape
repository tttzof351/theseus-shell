# Crop 224
Set TypingSpeed 100ms
Hide
Type@1ms "./start"
Enter
Wait+Screen /alex theseus-shell>/
Ctrl+L
Sleep 200ms
Type@1ms "cargo test --locked"
Enter
Wait+Screen /test result: ok/
Sleep 400ms
Type@1ms "cd ~"
Enter
Sleep 500ms
Wait+Screen /alex home>/
Ctrl+L
Sleep 300ms
Show
Sleep 400ms
Type "cd thes"
Sleep 550ms
Tab
Wait+Screen /Projects.theseus-shell/
Sleep 1100ms
Enter
Sleep 550ms
Type "git che"
Sleep 450ms
Tab
Wait+Screen /cherry-pick/
Sleep 1600ms
Enter
Sleep 500ms
Type " feat"
Sleep 450ms
Tab
Wait+Screen /checkout feature.login/
Sleep 1300ms
Enter
Wait+Screen /Switched to branch/
Sleep 900ms
Type "cargo te"
Wait+Screen /cargo test --locked/
Sleep 1800ms
Right
Sleep 1700ms
Hide
Ctrl+C
Type@1ms "/exit"
Enter
