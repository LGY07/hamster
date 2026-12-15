#pragma once
#include "api/units/time_delta.h"
#include <limits>
namespace webrtc {struct Timestamp {int64_t v;static Timestamp Micros(int64_t v){return {v};} static Timestamp MinusInfinity(){return {std::numeric_limits<int64_t>::min()};} bool IsFinite()const{return v!=std::numeric_limits<int64_t>::min();} bool IsInfinite()const{return !IsFinite();}auto operator<=>(const Timestamp&)const=default;TimeDelta operator-(Timestamp b)const{return {v-b.v};}};}
