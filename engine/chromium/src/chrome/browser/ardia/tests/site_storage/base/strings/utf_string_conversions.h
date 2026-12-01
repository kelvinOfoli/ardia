#pragma once
#include <string>
#include <string_view>
namespace base {
inline std::u16string UTF8ToUTF16(std::string_view text) {
  std::u16string out;
  for (size_t i = 0; i < text.size();) {
    const unsigned char c = static_cast<unsigned char>(text[i]);
    char32_t point = c;
    size_t length = 1;
    if (c >= 0xf0) {
      point = c & 0x07;
      length = 4;
    } else if (c >= 0xe0) {
      point = c & 0x0f;
      length = 3;
    } else if (c >= 0xc0) {
      point = c & 0x1f;
      length = 2;
    }
    for (size_t j = 1; j < length && i + j < text.size(); ++j) point = (point << 6) | (text[i + j] & 0x3f);
    i += length;
    if (point >= 0x10000) {
      point -= 0x10000;
      out.push_back(static_cast<char16_t>(0xd800 + (point >> 10)));
      out.push_back(static_cast<char16_t>(0xdc00 + (point & 0x3ff)));
    } else {
      out.push_back(static_cast<char16_t>(point));
    }
  }
  return out;
}
inline std::string UTF16ToUTF8(std::u16string_view text) {
  std::string out;
  for (size_t i = 0; i < text.size(); ++i) {
    char32_t point = text[i];
    if (point >= 0xd800 && point <= 0xdbff && i + 1 < text.size()) {
      point = 0x10000 + ((point - 0xd800) << 10) + (text[++i] - 0xdc00);
    }
    if (point < 0x80) {
      out.push_back(static_cast<char>(point));
    } else if (point < 0x800) {
      out.push_back(static_cast<char>(0xc0 | (point >> 6)));
      out.push_back(static_cast<char>(0x80 | (point & 0x3f)));
    } else if (point < 0x10000) {
      out.push_back(static_cast<char>(0xe0 | (point >> 12)));
      out.push_back(static_cast<char>(0x80 | ((point >> 6) & 0x3f)));
      out.push_back(static_cast<char>(0x80 | (point & 0x3f)));
    } else {
      out.push_back(static_cast<char>(0xf0 | (point >> 18)));
      out.push_back(static_cast<char>(0x80 | ((point >> 12) & 0x3f)));
      out.push_back(static_cast<char>(0x80 | ((point >> 6) & 0x3f)));
      out.push_back(static_cast<char>(0x80 | (point & 0x3f)));
    }
  }
  return out;
}
}
