import { createApp } from 'vue'
import App from './App.vue'
import RingDetails from './components/RingDetails.vue'
import Floating from './components/Floating.vue'
import Pet from './components/Pet.vue'
import { start, notify } from './state'
import './style.css'

const hash = location.hash
const pet = hash.startsWith('#pet')
const floating = hash === '#floating'
document.documentElement.classList.toggle('floating', floating)
document.documentElement.classList.toggle('pet', pet)
start()
  .then(() =>
    createApp(pet ? Pet : floating ? Floating : hash === '#ring-details' ? RingDetails : App).mount(
      '#app',
    ),
  )
  .catch((error) => {
    notify(error)
    document.getElementById('app')!.textContent = 'Quota 初始化失败，请重新打开应用。'
  })
