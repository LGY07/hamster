#pragma once
#include <cstdint>
#include <compare>
namespace webrtc { struct TimeDelta {int64_t v; static constexpr TimeDelta Micros(int64_t v){return {v};} static constexpr TimeDelta Millis(int64_t v){return {v*1000};} static constexpr TimeDelta Seconds(int64_t v){return {v*1000000};} static constexpr TimeDelta Zero(){return {0};} bool IsZero()const{return v==0;} int64_t ms()const{return v/1000;} auto operator<=>(const TimeDelta&)const=default; TimeDelta operator-(TimeDelta b)const{return {v-b.v};} }; }
