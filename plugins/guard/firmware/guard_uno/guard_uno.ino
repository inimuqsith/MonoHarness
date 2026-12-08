// AI Guard — firmware Arduino UNO untuk plugin `body-guard` (MonoHarness).
//
// Wiring (sesuai diagram):
//   PIR HC-SR501   OUT -> D2        VCC 5V, GND
//   LED Hijau      D6 -> 220R -> LED -> GND
//   LED Merah      D7 -> 220R -> LED -> GND
//   Buzzer (+)     D8               (-) GND
//   Servo SG90     Signal -> D9     VCC 5V, GND
//   LCD 16x2 I2C   SDA -> A4, SCL -> A5 (alamat 0x27, ganti ke 0x3F bila layar kosong)
//   (opsional) HC-SR04  TRIG -> D4, ECHO -> D5  — aktifkan USE_ULTRASONIC = 1 agar
//   gating jarak 30 cm benar-benar terukur (PIR tidak bisa mengukur jarak).
//
// Library: Servo (bawaan), Wire (bawaan), LiquidCrystal_I2C (Frank de Brabander).
//
// Protokol serial 9600 baud, satu baris teks per pesan ('\n'):
//   Arduino -> laptop : HELLO guard-uno 1 | MOTION 1 <cm|-1> | MOTION 0 | DOOR OPEN |
//                       DOOR CLOSED | OK <cmd> | ERR <pesan> | PONG | STATUS ...
//   Laptop -> Arduino : PING | OPEN | CLOSE | BEEP <ms> | ALARM <ms> | LCD <baris1>|<baris2> |
//                       CFG <kunci> <nilai> | STATUS
//   Kunci CFG: sample_ms, confirm_ms, clear_ms, max_cm, open_deg, close_deg

#include <Servo.h>
#include <Wire.h>
#include <LiquidCrystal_I2C.h>

#define USE_ULTRASONIC 0

const uint8_t PIN_PIR = 2;
const uint8_t PIN_TRIG = 4;
const uint8_t PIN_ECHO = 5;
const uint8_t PIN_LED_GREEN = 6;
const uint8_t PIN_LED_RED = 7;
const uint8_t PIN_BUZZER = 8;
const uint8_t PIN_SERVO = 9;

LiquidCrystal_I2C lcd(0x27, 16, 2);
Servo door;

// Parameter deteksi (bisa diubah dari laptop lewat CFG).
unsigned long sampleMs = 200;    // cek sensor tiap 200 ms
unsigned long confirmMs = 2000;  // gerak harus bertahan 2 dtk sebelum dianggap tamu
unsigned long clearMs = 8000;    // tanpa gerak 8 dtk -> tamu dianggap pergi
int maxCm = 30;                  // jarak maksimum (hanya bila USE_ULTRASONIC)
int openDeg = 90;
int closeDeg = 0;

bool doorOpen = false;
bool visitorPresent = false;
unsigned long lastSample = 0;
unsigned long motionSince = 0;   // 0 = belum ada gerak
unsigned long lastMotion = 0;
unsigned long buzzerUntil = 0;
bool alarmMode = false;
unsigned long alarmUntil = 0;

char lineBuf[72];
uint8_t lineLen = 0;

void lcdShow(const char *l1, const char *l2) {
  lcd.clear();
  lcd.setCursor(0, 0);
  lcd.print(l1);
  lcd.setCursor(0, 1);
  lcd.print(l2);
}

void setLeds(bool green) {
  digitalWrite(PIN_LED_GREEN, green ? HIGH : LOW);
  digitalWrite(PIN_LED_RED, green ? LOW : HIGH);
}

void beep(unsigned long ms) {
  tone(PIN_BUZZER, 2000);
  buzzerUntil = millis() + ms;
}

int readDistanceCm() {
#if USE_ULTRASONIC
  digitalWrite(PIN_TRIG, LOW);
  delayMicroseconds(2);
  digitalWrite(PIN_TRIG, HIGH);
  delayMicroseconds(10);
  digitalWrite(PIN_TRIG, LOW);
  unsigned long us = pulseIn(PIN_ECHO, HIGH, 25000UL);
  if (us == 0) return -1;
  return (int)(us / 58UL);
#else
  return -1;
#endif
}

bool presenceNow(int &cm) {
  bool pir = digitalRead(PIN_PIR) == HIGH;
  cm = readDistanceCm();
#if USE_ULTRASONIC
  return pir && cm > 0 && cm <= maxCm;
#else
  return pir;
#endif
}

void openDoor() {
  door.write(openDeg);
  doorOpen = true;
  alarmMode = false;
  setLeds(true);
  beep(600);
  lcdShow("Pintu TERBUKA", "Silakan masuk");
  Serial.println(F("DOOR OPEN"));
}

void closeDoor() {
  door.write(closeDeg);
  doorOpen = false;
  setLeds(false);
  lcdShow("AI Guard Agent", "Pintu terkunci");
  Serial.println(F("DOOR CLOSED"));
}

void printStatus() {
  Serial.print(F("STATUS door="));
  Serial.print(doorOpen ? F("open") : F("closed"));
  Serial.print(F(" visitor="));
  Serial.print(visitorPresent ? 1 : 0);
  Serial.print(F(" sample_ms="));
  Serial.print(sampleMs);
  Serial.print(F(" confirm_ms="));
  Serial.print(confirmMs);
  Serial.print(F(" clear_ms="));
  Serial.print(clearMs);
  Serial.print(F(" max_cm="));
  Serial.print(maxCm);
  Serial.print(F(" ultrasonic="));
  Serial.println(USE_ULTRASONIC);
}

void handleCfg(char *args) {
  char *key = strtok(args, " ");
  char *val = strtok(NULL, " ");
  if (!key || !val) { Serial.println(F("ERR cfg butuh <kunci> <nilai>")); return; }
  long v = atol(val);
  if (strcmp(key, "sample_ms") == 0) sampleMs = constrain(v, 50, 5000);
  else if (strcmp(key, "confirm_ms") == 0) confirmMs = constrain(v, 0, 30000);
  else if (strcmp(key, "clear_ms") == 0) clearMs = constrain(v, 1000, 120000);
  else if (strcmp(key, "max_cm") == 0) maxCm = constrain(v, 5, 400);
  else if (strcmp(key, "open_deg") == 0) openDeg = constrain(v, 0, 180);
  else if (strcmp(key, "close_deg") == 0) closeDeg = constrain(v, 0, 180);
  else { Serial.println(F("ERR kunci cfg tidak dikenal")); return; }
  Serial.print(F("OK CFG "));
  Serial.println(key);
}

void handleLine(char *line) {
  if (strcmp(line, "PING") == 0) { Serial.println(F("PONG")); return; }
  if (strcmp(line, "OPEN") == 0) { openDoor(); Serial.println(F("OK OPEN")); return; }
  if (strcmp(line, "CLOSE") == 0) { closeDoor(); Serial.println(F("OK CLOSE")); return; }
  if (strcmp(line, "STATUS") == 0) { printStatus(); return; }
  if (strncmp(line, "BEEP ", 5) == 0) {
    beep(constrain(atol(line + 5), 10, 5000));
    Serial.println(F("OK BEEP"));
    return;
  }
  if (strncmp(line, "ALARM ", 6) == 0) {
    alarmMode = true;
    alarmUntil = millis() + constrain(atol(line + 6), 100, 30000);
    lcdShow("!! PERINGATAN !!", "Akses ditolak");
    Serial.println(F("OK ALARM"));
    return;
  }
  if (strncmp(line, "LCD ", 4) == 0) {
    char *text = line + 4;
    char *sep = strchr(text, '|');
    char l1[17] = {0};
    char l2[17] = {0};
    if (sep) {
      *sep = 0;
      strncpy(l2, sep + 1, 16);
    }
    strncpy(l1, text, 16);
    lcdShow(l1, l2);
    Serial.println(F("OK LCD"));
    return;
  }
  if (strncmp(line, "CFG ", 4) == 0) { handleCfg(line + 4); return; }
  Serial.print(F("ERR perintah tidak dikenal: "));
  Serial.println(line);
}

void pollSerial() {
  while (Serial.available() > 0) {
    char c = (char)Serial.read();
    if (c == '\r') continue;
    if (c == '\n') {
      lineBuf[lineLen] = 0;
      if (lineLen > 0) handleLine(lineBuf);
      lineLen = 0;
    } else if (lineLen < sizeof(lineBuf) - 1) {
      lineBuf[lineLen++] = c;
    }
  }
}

void pollSensor(unsigned long now) {
  if (now - lastSample < sampleMs) return;
  lastSample = now;
  int cm = -1;
  bool present = presenceNow(cm);
  if (present) {
    lastMotion = now;
    if (motionSince == 0) motionSince = now;
    if (!visitorPresent && now - motionSince >= confirmMs) {
      visitorPresent = true;
      Serial.print(F("MOTION 1 "));
      Serial.println(cm);
      if (!doorOpen) lcdShow("Tamu terdeteksi", "Mohon tunggu...");
    }
  } else {
    motionSince = 0;
    if (visitorPresent && now - lastMotion >= clearMs) {
      visitorPresent = false;
      Serial.println(F("MOTION 0"));
    }
  }
}

void pollOutputs(unsigned long now) {
  if (buzzerUntil != 0 && (long)(now - buzzerUntil) >= 0) {
    noTone(PIN_BUZZER);
    buzzerUntil = 0;
  }
  if (alarmMode) {
    bool on = (now / 250) % 2 == 0;
    digitalWrite(PIN_LED_RED, on ? HIGH : LOW);
    if (on) tone(PIN_BUZZER, 2800); else noTone(PIN_BUZZER);
    if ((long)(now - alarmUntil) >= 0) {
      alarmMode = false;
      noTone(PIN_BUZZER);
      setLeds(doorOpen);
      lcdShow("AI Guard Agent", doorOpen ? "Pintu terbuka" : "Pintu terkunci");
    }
  }
}

void setup() {
  Serial.begin(9600);
  pinMode(PIN_PIR, INPUT);
  pinMode(PIN_LED_GREEN, OUTPUT);
  pinMode(PIN_LED_RED, OUTPUT);
  pinMode(PIN_BUZZER, OUTPUT);
#if USE_ULTRASONIC
  pinMode(PIN_TRIG, OUTPUT);
  pinMode(PIN_ECHO, INPUT);
#endif
  door.attach(PIN_SERVO);
  lcd.init();
  lcd.backlight();
  door.write(closeDeg);
  setLeds(false);
  lcdShow("AI Guard Agent", "Ready...");
  Serial.println(F("HELLO guard-uno 1"));
}

void loop() {
  unsigned long now = millis();
  pollSerial();
  pollSensor(now);
  pollOutputs(now);
}
