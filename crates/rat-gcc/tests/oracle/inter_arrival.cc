// Runs the unmodified upstream implementation; shims only provide time units/logging.
#include <iostream>
#include "modules/congestion_controller/goog_cc/inter_arrival_delta.h"
int main(){webrtc::InterArrivalDelta estimator(webrtc::TimeDelta::Millis(5));long long s,a,t,b;while(std::cin>>s>>a>>t>>b){webrtc::TimeDelta ds{},da{};int db=0;bool ok=estimator.ComputeDeltas(webrtc::Timestamp::Micros(s),webrtc::Timestamp::Micros(a),webrtc::Timestamp::Micros(t),b,&ds,&da,&db);std::cout<<s<<" "<<a<<" "<<t<<" "<<b<<" "<<ok<<" "<<(ok?ds.v:0)<<" "<<(ok?da.v:0)<<" "<<(ok?db:0)<<"\n";}}
