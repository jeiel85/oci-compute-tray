# 테스트 전용 자료

- `test_key_2048.pem`: 단위 테스트를 위해 로컬에서 새로 만든 **테스트 전용 RSA 키**입니다. 어떤 OCI 계정에도 등록하지 않았고 실제 자격 증명이 아닙니다.
- `test_key_2048.fingerprint`: 위 키의 공개키 지문(`openssl pkey -pubout -outform DER | openssl md5 -c`).
- `doc_get_signature.txt`: OCI 서명 문서의 예제 키(1024비트, 문서에 공개된 값)로 문서 GET 예제의 서명 문자열을 `openssl dgst -sha256 -sign`으로 서명한 값.
