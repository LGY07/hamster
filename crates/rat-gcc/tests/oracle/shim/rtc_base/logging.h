#pragma once
struct DiscardLog {template<class T> DiscardLog& operator<<(const T&){return *this;}};
#define RTC_LOG(x) DiscardLog{}
