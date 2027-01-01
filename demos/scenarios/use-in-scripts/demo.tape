# Crop 475
Set TypingSpeed 64ms
Hide
Type@1ms "./start bash"
Enter
Sleep 850ms
Ctrl+L
Sleep 300ms
Show
Sleep 280ms
Type 'theseus -p "Review the staged changes"'
Sleep 530ms
Enter
Wait+Screen /Invalid ports cause a panic/
Sleep 1700ms
Type@52ms 'theseus --config ./ci.jsonc -p "Check for outdated dependencies"'
Sleep 700ms
Enter
Wait+Screen /Cargo.lock is unchanged/
Sleep 3200ms
Hide
Sleep 200ms
Type@1ms "exit"
Enter
