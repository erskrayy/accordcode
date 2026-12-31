.global _start
.section .text
_start:
  ldr x0,=0x09000000
  adr x1,msg
1:
  ldrb w2,[x1],#1
  cbz w2,2f
  strb w2,[x0]
  b 1b
2:
  wfe
  b 2b
msg: .asciz "ACCORD ARM64 TCG EXECUTION PASS\n"
