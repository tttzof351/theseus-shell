# Crop 414
Set TypingSpeed 85ms
Hide
Type@1ms "./start"
Enter
Wait+Screen /alex mail>/
Sleep 200ms
Ctrl+L
Sleep 300ms
Type@1ms "cd /tmp"
Enter
Wait+Screen /alex tmp>/
Type@1ms "cat ~/Projects/mail/delivery.txt"
Enter
Wait+Screen /Queue empty/
Type@1ms "cd ~/Projects/mail"
Enter
Sleep 400ms
Type@1ms "ls"
Enter
Sleep 350ms
Ctrl+L
Sleep 300ms
Show
Sleep 400ms
Type "/history"
Sleep 450ms
Enter
Wait+Screen /Command history/
Sleep 1400ms
Ctrl+F
Wait+Screen /Output:/
Sleep 450ms
Type "timeout"
Wait+Screen /Output: timeout/
Sleep 1700ms
Ctrl+O
Wait+Screen /Esc: back/
Wait+Screen /Delivered on attempt 2/
Sleep 3400ms
Hide
Escape
Sleep 200ms
Escape
Sleep 200ms
Type@1ms "/exit"
Enter
