// Moerat exposes tint for the track only. Keep its actual lens motion and
// lighting, tinting the individual shapes as they reach the shared scene.
export function bindLens(surface,tints,onLift){
  const draw=surface.setShapes;
  let lifted=false;
  surface.setShapes=(shapes,layer)=>{
    // Refract labels throughout the lift, including release and cancellation.
    // At rest WebView2 renders sharp native text, even at fractional DPI.
    if(onLift&&layer==='lens'){
      const visible=shapes.some(shape=>shape.role==='lens');
      if(visible!==lifted){
        lifted=visible;
        onLift(lifted);
      }
    }
    return draw.call(surface,shapes.map(shape=>{
      const tint=tints[shape.role];
      return tint?{...shape,tint}:shape;
    }),layer);
  };
  return ()=>{
    surface.setShapes=draw;
    if(lifted)onLift(false);
  };
}
