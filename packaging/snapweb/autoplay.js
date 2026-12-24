// Clicks the play button of snapweb on load. Tied to snapweb 0.9.3, whose play icon has the path M8 5v14.
(function(){var done=false;
function hit(){if(done)return true;var bs=document.getElementsByTagName("button");for(var i=0;i<bs.length;i++){var p=bs[i].querySelector&&bs[i].querySelector("path");if(p&&(p.getAttribute("d")||"").indexOf("M8 5v14")===0){try{bs[i].click();}catch(e){}done=true;return true;}}return false;}
function go(){if(hit())return;var mo=new MutationObserver(function(){if(hit()){try{mo.disconnect();}catch(e){}}});try{mo.observe(document.documentElement,{childList:true,subtree:true});}catch(e){}setTimeout(function(){try{mo.disconnect();}catch(e){}if(!done){try{console.warn("[pidash] snapweb play button (M8 5v14, snapweb 0.9.3) not found after 15 s");}catch(e){}}},15000);}
if(document.readyState==="loading")document.addEventListener("DOMContentLoaded",go);else go();})();
